//! Wire types, validation, and starter templates for Keel Automations. No I/O.

use serde::{Deserialize, Serialize};

pub const AUTOMATION_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_DURATION_SECS: u64 = 600;

/// How an automation is triggered on a recurring basis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationScheduleKind {
    #[default]
    Manual,
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Cron,
}

impl AutomationScheduleKind {
    pub const ALL: [Self; 6] = [
        Self::Manual,
        Self::Hourly,
        Self::Daily,
        Self::Weekdays,
        Self::Weekly,
        Self::Cron,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual only",
            Self::Hourly => "Hourly",
            Self::Daily => "Daily",
            Self::Weekdays => "Weekdays",
            Self::Weekly => "Weekly",
            Self::Cron => "Custom cron",
        }
    }
}

/// Behavior when one or more scheduled slots were missed (e.g. Mac asleep).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissedPolicy {
    #[default]
    RunOnce,
    Skip,
}

impl MissedPolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::RunOnce => "Run once on wake",
            Self::Skip => "Skip missed runs",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationSchedule {
    #[serde(default)]
    pub kind: AutomationScheduleKind,
    /// Local wall-clock time (`HH:MM`) used by `Daily`, `Weekdays`, and `Weekly`.
    #[serde(default = "default_schedule_time")]
    pub time: String,
    /// Day of week (`0 = Mon` .. `6 = Sun`) used by `Weekly`.
    #[serde(default)]
    pub weekday: u8,
    /// Standard 5-field cron expression (`min hour dom mon dow`) when `kind == Cron`.
    #[serde(default)]
    pub cron: String,
    #[serde(default)]
    pub missed_policy: MissedPolicy,
}

fn default_schedule_time() -> String {
    "09:00".to_string()
}

impl Default for AutomationSchedule {
    fn default() -> Self {
        Self {
            kind: AutomationScheduleKind::Manual,
            time: default_schedule_time(),
            weekday: 0,
            cron: String::new(),
            missed_policy: MissedPolicy::RunOnce,
        }
    }
}

impl AutomationSchedule {
    /// Human-readable one-line description for lists and headers.
    pub fn summary(&self) -> String {
        match self.kind {
            AutomationScheduleKind::Manual => "Manual only".to_string(),
            AutomationScheduleKind::Hourly => "Every hour".to_string(),
            AutomationScheduleKind::Daily => format!("Daily at {}", self.display_time()),
            AutomationScheduleKind::Weekdays => format!("Weekdays at {}", self.display_time()),
            AutomationScheduleKind::Weekly => {
                format!("{}s at {}", weekday_name(self.weekday), self.display_time())
            }
            AutomationScheduleKind::Cron => {
                let expr = self.cron.trim();
                if expr.is_empty() {
                    "Cron (unset)".to_string()
                } else {
                    format!("Cron · {expr}")
                }
            }
        }
    }

    pub fn display_time(&self) -> &str {
        let t = self.time.trim();
        if t.is_empty() { "09:00" } else { t }
    }

    /// Parses `HH:MM` into `(hour, minute)`.
    pub fn parse_time(&self) -> Option<(u8, u8)> {
        let mut parts = self.display_time().split(':');
        let h: u8 = parts.next()?.trim().parse().ok()?;
        let m: u8 = parts.next()?.trim().parse().ok()?;
        if parts.next().is_some() || h > 23 || m > 59 {
            return None;
        }
        Some((h, m))
    }
}

pub fn weekday_name(day: u8) -> &'static str {
    match day % 7 {
        0 => "Monday",
        1 => "Tuesday",
        2 => "Wednesday",
        3 => "Thursday",
        4 => "Friday",
        5 => "Saturday",
        _ => "Sunday",
    }
}

/// Isolation and write boundary for an automation run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationExecutionMode {
    /// Safe default: runs with `plan_mode = true` (read-only analysis & digests).
    #[default]
    ReadOnly,
    /// Creates an isolated git worktree + branch (`keel/auto/<slug>-<stamp>`).
    Worktree,
    /// Runs directly in the target workspace directory.
    Workspace,
}

impl AutomationExecutionMode {
    pub const ALL: [Self; 3] = [Self::ReadOnly, Self::Worktree, Self::Workspace];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Worktree => "worktree",
            Self::Workspace => "workspace",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "worktree" => Self::Worktree,
            "workspace" => Self::Workspace,
            _ => Self::ReadOnly,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read-only",
            Self::Worktree => "Isolated worktree",
            Self::Workspace => "Direct workspace",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ReadOnly => "Inspects files and produces a report without editing code.",
            Self::Worktree => "Runs in a fresh git worktree branch so your checkout stays clean.",
            Self::Workspace => "Runs directly in the target folder with normal workspace access.",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationNotifyMode {
    Always,
    #[default]
    OnReview,
    OnError,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationExecution {
    #[serde(default)]
    pub mode: AutomationExecutionMode,
    /// [`crate::PermissionMode`] name (`"ask"`, `"auto_edit"`, `"full_access"`). Empty = `"ask"`.
    #[serde(default)]
    pub permission: String,
    /// Inject and maintain per-automation rolling `MEMORY.md` across runs.
    #[serde(default = "default_true")]
    pub memory: bool,
    /// Per-run watchdog timeout in seconds.
    #[serde(default = "default_max_duration_secs")]
    pub max_duration_secs: u64,
    #[serde(default)]
    pub notify: AutomationNotifyMode,
}

fn default_true() -> bool {
    true
}

fn default_max_duration_secs() -> u64 {
    DEFAULT_MAX_DURATION_SECS
}

impl Default for AutomationExecution {
    fn default() -> Self {
        Self {
            mode: AutomationExecutionMode::ReadOnly,
            permission: String::new(),
            memory: true,
            max_duration_secs: DEFAULT_MAX_DURATION_SECS,
            notify: AutomationNotifyMode::OnReview,
        }
    }
}

/// Persistent definition stored at `{profile}/automations/<id>/automation.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationConfig {
    #[serde(default = "default_schema")]
    pub schema: u32,
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub space_id: String,
    #[serde(default)]
    pub cwd: String,
    pub prompt: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub harness: String,
    /// Stable teammate identity. A missing owner must never fall back to the main agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teammate_id: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub schedule: AutomationSchedule,
    #[serde(default)]
    pub execution: AutomationExecution,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_schema() -> u32 {
    AUTOMATION_SCHEMA_VERSION
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationTriggerKind {
    #[default]
    Manual,
    Scheduled,
}

impl AutomationTriggerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Scheduled => "scheduled",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "scheduled" => Self::Scheduled,
            _ => Self::Manual,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationReviewState {
    #[default]
    Unread,
    NeedsApproval,
    Archived,
    Promoted,
}

impl AutomationReviewState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unread => "unread",
            Self::NeedsApproval => "needs_approval",
            Self::Archived => "archived",
            Self::Promoted => "promoted",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "needs_approval" => Self::NeedsApproval,
            "archived" => Self::Archived,
            "promoted" => Self::Promoted,
            _ => Self::Unread,
        }
    }

    pub fn is_queue_visible(self) -> bool {
        matches!(self, Self::Unread | Self::NeedsApproval)
    }
}

/// Metadata attached to a `ChatRow` created by an automation run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRunSource {
    pub automation_id: String,
    #[serde(default)]
    pub automation_name: String,
    pub run_id: String,
    #[serde(default)]
    pub trigger: AutomationTriggerKind,
    #[serde(default)]
    pub execution_mode: AutomationExecutionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub review_state: AutomationReviewState,
}

/// Engine-computed runtime view returned by `automations_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    pub config: AutomationConfig,
    #[serde(default)]
    pub next_run_at: Option<i64>,
    #[serde(default)]
    pub last_run_at: Option<i64>,
    #[serde(default)]
    pub last_run_status: String,
    #[serde(default)]
    pub running_chat_id: Option<String>,
    #[serde(default)]
    pub unread_count: u32,
}

/// Built-in starter template shown in the New Automation sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationTemplate {
    pub id: &'static str,
    pub name: &'static str,
    pub tagline: &'static str,
    pub prompt: &'static str,
    pub schedule_kind: AutomationScheduleKind,
    pub time: &'static str,
    pub mode: AutomationExecutionMode,
    pub needs_workspace: bool,
}

pub fn starter_templates() -> Vec<AutomationTemplate> {
    vec![
        AutomationTemplate {
            id: "morning-repo-digest",
            name: "Morning Repo Digest",
            tagline: "Summarize recent commits, open PRs, and potential risks.",
            prompt: "Review git commits from the last 24 hours and any uncommitted or branch activity. Summarize key changes, highlight risky diffs or failing tests, and list top items to pay attention to today.",
            schedule_kind: AutomationScheduleKind::Weekdays,
            time: "09:00",
            mode: AutomationExecutionMode::ReadOnly,
            needs_workspace: true,
        },
        AutomationTemplate {
            id: "overnight-code-audit",
            name: "Overnight Code Audit",
            tagline: "Scan recent changes for bugs, edge cases, and regressions.",
            prompt: "Inspect recent changes in this repository for subtle bugs, unhandled error paths, race conditions, or missing tests. Report concrete findings with file paths and line numbers; skip stylistic nits.",
            schedule_kind: AutomationScheduleKind::Daily,
            time: "08:00",
            mode: AutomationExecutionMode::ReadOnly,
            needs_workspace: true,
        },
        AutomationTemplate {
            id: "weekly-cleanup-draft",
            name: "Weekly Cleanup Draft",
            tagline: "Fix small lint/TODO debt in an isolated git worktree branch.",
            prompt: "Find one small, high-confidence cleanup (dead code, stale TODO, or failing lint) in this repository, fix it cleanly, run the relevant tests, and summarize the diff for review.",
            schedule_kind: AutomationScheduleKind::Weekly,
            time: "09:00",
            mode: AutomationExecutionMode::Worktree,
            needs_workspace: true,
        },
        AutomationTemplate {
            id: "daily-brief",
            name: "Daily No-Repo Brief",
            tagline: "General recurring check-in or research digest without a repo.",
            prompt: "Prepare a concise daily briefing based on my saved automation memory and any configured tools. Keep it to 5 bullet points max.",
            schedule_kind: AutomationScheduleKind::Daily,
            time: "08:30",
            mode: AutomationExecutionMode::ReadOnly,
            needs_workspace: false,
        },
    ]
}

/// Validates an automation slug (`^[a-z0-9][a-z0-9-]{0,63}$`).
pub fn validate_automation_slug(slug: &str) -> Result<(), String> {
    let bytes = slug.as_bytes();
    let ok_first = bytes
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let ok_rest = bytes[1.min(bytes.len())..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !ok_first || !ok_rest || bytes.len() > 64 {
        return Err(format!(
            "automation id must match [a-z0-9][a-z0-9-]{{0,63}}: {slug:?}"
        ));
    }
    Ok(())
}

/// Converts a human display name into a valid automation slug.
pub fn slugify_automation_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in name.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "automation".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_validation_and_slugify() {
        assert!(validate_automation_slug("morning-digest").is_ok());
        assert!(validate_automation_slug("a1").is_ok());
        assert!(validate_automation_slug("").is_err());
        assert!(validate_automation_slug("-bad").is_err());
        assert!(validate_automation_slug("Bad_Slug").is_err());
        assert_eq!(
            slugify_automation_name("Morning Repo Digest!"),
            "morning-repo-digest"
        );
        assert_eq!(slugify_automation_name("   "), "automation");
    }

    #[test]
    fn schedule_summary_and_time_parse() {
        let s = AutomationSchedule {
            kind: AutomationScheduleKind::Weekdays,
            time: "08:30".into(),
            ..Default::default()
        };
        assert_eq!(s.summary(), "Weekdays at 08:30");
        assert_eq!(s.parse_time(), Some((8, 30)));
    }
}
