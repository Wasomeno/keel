//! A closed, display-only grammar for one two-candidate decision. Both input
//! and stored envelopes pass through the same validation. Version 1 remains
//! readable for replay; version 2 clarifies that `pass` means qualification /
//! recommendation (never deployment authorization) and enforces consistency
//! between the verdict, required metric statuses, and blockers. Nothing in a
//! brief can turn a reported value or blocker into a host verification receipt.

use serde::Serialize;
use serde_json::{Map, Value, json};

pub const COMPONENT: &str = "decision_brief";
pub const VERSION: u64 = 2;
pub const LEGACY_VERSION: u64 = 1;
pub const MAX_ID: usize = 32;
pub const MAX_LABEL: usize = 64;
pub const MAX_VALUE: usize = 80;
pub const MAX_TAKEAWAY: usize = 220;
pub const MAX_NOTE: usize = 180;
pub const MAX_METRICS: usize = 4;
pub const MAX_NOTES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Selected candidate meets stated criteria. Recommendation only — never
    /// permission to deploy or a release action. Accepted from legacy `"ship"`.
    Pass,
    /// A known blocker, unmet requirement, or explicitly not-run required check
    /// prevents recommending a candidate.
    Hold,
    /// Missing or unattributable evidence prevents a responsible decision.
    InsufficientEvidence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// Reported by the agent from context or tool output, not host-verified.
    AgentReported,
    /// Supplied directly by the user as input data, not run or verified by Keel.
    UserSupplied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricRole {
    Required,
    Context,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CellStatus {
    Met,
    Failed,
    NotRun,
    Unknown,
    Context,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockerKind {
    Failed,
    NotRun,
    Unmet,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Cell {
    pub candidate_id: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<CellStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Metric {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<MetricRole>,
    /// Always aligned with the declared candidate order, no matter how the
    /// two input cells were ordered.
    pub cells: [Cell; 2],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Blocker {
    pub candidate_id: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<BlockerKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DecisionBrief {
    pub decision: Decision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_candidate_id: Option<String>,
    pub takeaway: String,
    pub provenance: Provenance,
    pub candidates: [Candidate; 2],
    pub metrics: Vec<Metric>,
    pub blockers: Vec<Blocker>,
    pub unknowns: Vec<String>,
}

const V1_ARG_FIELDS: &[&str] = &[
    "decision",
    "selected_candidate_id",
    "takeaway",
    "candidates",
    "metrics",
    "blockers",
    "unknowns",
];

const V2_ARG_FIELDS: &[&str] = &[
    "decision",
    "selected_candidate_id",
    "takeaway",
    "provenance",
    "candidates",
    "metrics",
    "blockers",
    "unknowns",
];

impl DecisionBrief {
    /// The canonical transcript envelope. This is intentionally not the tool's
    /// argument shape: only the local tool adds the component and version.
    pub fn to_spec(&self) -> Value {
        let mut spec = json!(self);
        spec["component"] = json!(COMPONENT);
        spec["version"] = json!(VERSION);
        spec
    }

    /// When every blocker (or unmet/not-run cell) belongs to one candidate,
    /// return that candidate's ID so the headline names who is on hold.
    pub fn hold_subject_id(&self) -> Option<&str> {
        if self.decision != Decision::Hold {
            return None;
        }
        let mut found: Option<&str> = None;
        for id in self.blockers.iter().map(|b| b.candidate_id.as_str()) {
            match found {
                None => found = Some(id),
                Some(prev) if prev == id => {}
                Some(_) => return None,
            }
        }
        if found.is_some() {
            return found;
        }
        for metric in &self.metrics {
            if metric.role == Some(MetricRole::Context) {
                continue;
            }
            for cell in &metric.cells {
                if matches!(cell.status, Some(CellStatus::Failed | CellStatus::NotRun)) {
                    match found {
                        None => found = Some(cell.candidate_id.as_str()),
                        Some(prev) if prev == cell.candidate_id => {}
                        Some(_) => return None,
                    }
                }
            }
        }
        found
    }

    /// True when a `hold` brief is caused strictly by incomplete (`not_run`)
    /// required checks on the held subject, with no reported failures or other
    /// unmet blockers on that subject. Baseline/other-candidate context cells
    /// marked `failed` must not turn a `not_run` hold into a failure.
    pub fn is_hold_incomplete_only(&self) -> bool {
        if self.decision != Decision::Hold {
            return false;
        }
        let subject = self.hold_subject_id();
        let blocker_not_run = self.blockers.iter().any(|b| b.kind == Some(BlockerKind::NotRun));
        let blocker_other = self
            .blockers
            .iter()
            .any(|b| !matches!(b.kind, Some(BlockerKind::NotRun)));
        if blocker_other {
            return false;
        }
        let matches_subject = |candidate_id: &str| subject.is_none_or(|id| candidate_id == id);
        let cell_not_run = self.metrics.iter().any(|m| {
            m.role != Some(MetricRole::Context)
                && m.cells
                    .iter()
                    .any(|c| matches_subject(&c.candidate_id) && c.status == Some(CellStatus::NotRun))
        });
        let cell_failed = self.metrics.iter().any(|m| {
            m.role != Some(MetricRole::Context)
                && m.cells
                    .iter()
                    .any(|c| matches_subject(&c.candidate_id) && c.status == Some(CellStatus::Failed))
        });
        !cell_failed && (blocker_not_run || cell_not_run)
    }
}

pub fn from_args(args: &Value) -> Result<DecisionBrief, String> {
    let args = fields(args, V2_ARG_FIELDS, "Decision Brief")?;
    parse_fields(args, VERSION, true)
}

pub fn parse(spec: &Value) -> Result<DecisionBrief, String> {
    let object = spec.as_object().ok_or("Expected a Decision Brief object")?;
    if spec["component"] != COMPONENT {
        return Err("Unknown Decision Brief component".into());
    }
    let version = spec["version"]
        .as_u64()
        .ok_or("Unknown Decision Brief version")?;
    let allowed = match version {
        LEGACY_VERSION => V1_ARG_FIELDS,
        VERSION => V2_ARG_FIELDS,
        _ => return Err("Unknown Decision Brief version".into()),
    };
    if object.len() > allowed.len() + 2
        || object
            .keys()
            .any(|key| !matches!(key.as_str(), "component" | "version") && !allowed.contains(&key.as_str()))
    {
        return Err("Unexpected Decision Brief envelope field".into());
    }
    parse_fields(object, version, false)
}

fn fields<'a>(
    value: &'a Value,
    allow: &[&str],
    context: &str,
) -> Result<&'a Map<String, Value>, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("Expected a {context} object"))?;
    if let Some(extra) = obj.keys().find(|key| !allow.contains(&key.as_str())) {
        return Err(format!(
            "Unexpected field '{extra}' in {context}; use only {}",
            allow.join(", ")
        ));
    }
    Ok(obj)
}

fn array<'a>(
    value: Option<&'a Value>,
    min: usize,
    max: usize,
    label: &str,
) -> Result<&'a [Value], String> {
    if min == 0 && value.is_none() {
        return Ok(&[]);
    }
    value
        .and_then(Value::as_array)
        .filter(|a| (min..=max).contains(&a.len()))
        .map(Vec::as_slice)
        .ok_or_else(|| format!("Expected {min}–{max} {label}"))
}

fn candidate_id(value: &Value) -> Result<&str, String> {
    let bad = "Candidate IDs need 1–32 lowercase letters/digits, with optional hyphens or underscores after the first character";
    let id = value.as_str().ok_or(bad)?;
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if id.len() > MAX_ID
        || !id.as_bytes().first().copied().is_some_and(alnum)
        || !id.bytes().all(|b| alnum(b) || matches!(b, b'-' | b'_'))
    {
        return Err(bad.into());
    }
    Ok(id)
}

fn plain(value: &Value, max: usize, field: &str) -> Result<String, String> {
    let msg = || {
        format!(
            "{field} needs a single line of plain text (up to {max} characters), with no links or markup"
        )
    };
    let s = value.as_str().ok_or_else(msg)?;
    // Prevent a long value from hiding inside leading or trailing whitespace.
    if s.len() > max * 4
        || s.chars().count() > max
        || s.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
                )
        })
    {
        return Err(msg());
    }
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    let tag_like = lower
        .bytes()
        .zip(lower.bytes().skip(1))
        .any(|(a, b)| a == b'<' && (b.is_ascii_alphabetic() || matches!(b, b'!' | b'/' | b'?')));
    if s.is_empty()
        || tag_like
        || [
            "://",
            "www.",
            "mailto:",
            "javascript:",
            "vbscript:",
            "data:text/",
            "file:",
            "](",
            "`",
        ]
        .iter()
        .any(|needle| lower.contains(*needle))
    {
        return Err(msg());
    }
    Ok(s.to_owned())
}

fn parse_provenance(value: Option<&Value>) -> Result<Provenance, String> {
    match value.and_then(Value::as_str) {
        None => Ok(Provenance::AgentReported),
        Some("agent_reported") => Ok(Provenance::AgentReported),
        Some("user_supplied") => Ok(Provenance::UserSupplied),
        _ => Err(
            "provenance must be 'agent_reported' or 'user_supplied' (a brief cannot claim host verification)"
                .into(),
        ),
    }
}

fn parse_metric_role(value: Option<&Value>) -> Result<Option<MetricRole>, String> {
    match value {
        None => Ok(None),
        Some(v) => match v.as_str() {
            Some("required") => Ok(Some(MetricRole::Required)),
            Some("context") => Ok(Some(MetricRole::Context)),
            _ => Err("metric role must be 'required' or 'context'".into()),
        },
    }
}

fn parse_cell_status(value: Option<&Value>) -> Result<Option<CellStatus>, String> {
    match value {
        None => Ok(None),
        Some(v) => match v.as_str() {
            Some("met") => Ok(Some(CellStatus::Met)),
            Some("failed") => Ok(Some(CellStatus::Failed)),
            Some("not_run") => Ok(Some(CellStatus::NotRun)),
            Some("unknown") => Ok(Some(CellStatus::Unknown)),
            Some("context") => Ok(Some(CellStatus::Context)),
            _ => Err("cell status must be 'met', 'failed', 'not_run', 'unknown', or 'context'".into()),
        },
    }
}

fn parse_blocker_kind(value: Option<&Value>) -> Result<Option<BlockerKind>, String> {
    match value {
        None => Ok(None),
        Some(v) => match v.as_str() {
            Some("failed") => Ok(Some(BlockerKind::Failed)),
            Some("not_run") => Ok(Some(BlockerKind::NotRun)),
            Some("unmet") => Ok(Some(BlockerKind::Unmet)),
            Some("other") => Ok(Some(BlockerKind::Other)),
            _ => Err("blocker kind must be 'failed', 'not_run', 'unmet', or 'other'".into()),
        },
    }
}

fn parse_fields(
    o: &Map<String, Value>,
    version: u64,
    strict_new_call: bool,
) -> Result<DecisionBrief, String> {
    let is_v2 = version == VERSION;
    let required = |k: &str| o.get(k).ok_or_else(|| format!("Missing {k}"));
    let decision = match required("decision")?.as_str() {
        Some("pass") if is_v2 => Decision::Pass,
        Some("ship") if !is_v2 || strict_new_call => Decision::Pass,
        Some("hold") => Decision::Hold,
        Some("insufficient_evidence") => Decision::InsufficientEvidence,
        _ => {
            return Err(if is_v2 {
                "Decision must be 'pass', 'hold', or 'insufficient_evidence'".into()
            } else {
                "Decision must be 'ship', 'hold', or 'insufficient_evidence'".into()
            });
        }
    };
    let takeaway = plain(required("takeaway")?, MAX_TAKEAWAY, "Takeaway")?;
    let provenance = if is_v2 {
        parse_provenance(o.get("provenance"))?
    } else {
        Provenance::AgentReported
    };
    let candidate = |v: &Value| -> Result<Candidate, String> {
        fields(v, &["id", "label"], "candidate")?;
        Ok(Candidate {
            id: candidate_id(&v["id"])?.to_owned(),
            label: plain(&v["label"], MAX_LABEL, "Candidate label")?,
        })
    };
    let declared = array(o.get("candidates"), 2, 2, "candidates")?;
    let candidates = [candidate(&declared[0])?, candidate(&declared[1])?];
    if candidates[0].id == candidates[1].id
        || candidates[0].label.to_lowercase() == candidates[1].label.to_lowercase()
    {
        return Err("Give both candidates distinct IDs and labels".into());
    }
    let subject = |v: &Value| -> Result<usize, String> {
        let id = candidate_id(v)?;
        candidates
            .iter()
            .position(|c| c.id == id)
            .ok_or("Reference a declared candidate ID".into())
    };
    let selected_candidate_id = match (decision, o.get("selected_candidate_id")) {
        (Decision::Pass, Some(id)) => Some(candidates[subject(id)?].id.clone()),
        (Decision::Pass, None) => {
            return Err("A pass decision needs selected_candidate_id".into());
        }
        (_, Some(_)) => {
            return Err("Only a pass decision can select a qualifying candidate".into());
        }
        (_, None) => None,
    };

    let metric_fields: &[&str] = if is_v2 {
        &["label", "role", "cells"]
    } else {
        &["label", "cells"]
    };
    let cell_fields: &[&str] = if is_v2 {
        &["candidate_id", "value", "status"]
    } else {
        &["candidate_id", "value"]
    };
    let max_metrics = if is_v2 { MAX_METRICS } else { 3 };
    let mut metrics: Vec<Metric> = Vec::new();
    for metric in array(o.get("metrics"), 1, max_metrics, "metric rows")? {
        let metric_obj = fields(metric, metric_fields, "metric")?;
        let label = plain(&metric["label"], MAX_LABEL, "Metric label")?;
        if metrics
            .iter()
            .any(|m| m.label.to_lowercase() == label.to_lowercase())
        {
            return Err("Give each metric a distinct label".into());
        }
        let role = if is_v2 {
            parse_metric_role(metric_obj.get("role"))?
        } else {
            None
        };
        let mut slots = [None, None];
        for cell in array(metric.get("cells"), 2, 2, "cells per metric")? {
            let cell_obj = fields(cell, cell_fields, "metric cell")?;
            let i = subject(&cell["candidate_id"])?;
            if slots[i].is_some() {
                return Err("Each metric needs one cell for each candidate".into());
            }
            let status = if is_v2 {
                parse_cell_status(cell_obj.get("status"))?
            } else {
                None
            };
            slots[i] = Some(Cell {
                candidate_id: candidates[i].id.clone(),
                value: plain(&cell["value"], MAX_VALUE, "Metric value")?,
                status,
            });
        }
        let [Some(left), Some(right)] = slots else {
            return Err("Each metric needs one cell for each candidate".into());
        };
        metrics.push(Metric {
            label,
            role,
            cells: [left, right],
        });
    }

    let blocker_fields: &[&str] = if is_v2 {
        &["candidate_id", "description", "kind"]
    } else {
        &["candidate_id", "description"]
    };
    let mut blockers = Vec::new();
    for blocker in array(o.get("blockers"), 0, MAX_NOTES, "blockers")? {
        let blocker_obj = fields(blocker, blocker_fields, "blocker")?;
        let i = subject(&blocker["candidate_id"])?;
        if selected_candidate_id.as_ref() == Some(&candidates[i].id) {
            return Err("A candidate with a listed blocker cannot be selected as pass".into());
        }
        let kind = if is_v2 {
            parse_blocker_kind(blocker_obj.get("kind"))?
        } else {
            None
        };
        let blocker = Blocker {
            candidate_id: candidates[i].id.clone(),
            description: plain(&blocker["description"], MAX_NOTE, "Blocker")?,
            kind,
        };
        if blockers.contains(&blocker) {
            return Err("Do not repeat a blocker".into());
        }
        blockers.push(blocker);
    }

    let mut unknowns = Vec::new();
    for unknown in array(
        o.get("unknowns"),
        if decision == Decision::InsufficientEvidence {
            1
        } else {
            0
        },
        MAX_NOTES,
        "unknowns",
    )? {
        let unknown = plain(unknown, MAX_NOTE, "Unknown")?;
        if unknowns.contains(&unknown) {
            return Err("Do not repeat an unknown".into());
        }
        unknowns.push(unknown);
    }

    // Consistency guardrails between declared statuses, blockers, and verdict.
    if let Some(selected_id) = selected_candidate_id.as_deref() {
        let selected_label = candidates
            .iter()
            .find(|c| c.id == selected_id)
            .map_or(selected_id, |c| c.label.as_str());
        for metric in &metrics {
            if metric.role == Some(MetricRole::Context) {
                continue;
            }
            if let Some(cell) = metric.cells.iter().find(|c| c.candidate_id == selected_id) {
                match cell.status {
                    Some(CellStatus::Failed) => {
                        return Err(format!(
                            "Cannot mark {selected_label} as pass: '{}' is failed. Use 'hold'.",
                            metric.label
                        ));
                    }
                    Some(CellStatus::NotRun) => {
                        return Err(format!(
                            "Cannot mark {selected_label} as pass: '{}' was not run. Use 'hold' (incomplete) when required, or 'insufficient_evidence'.",
                            metric.label
                        ));
                    }
                    Some(CellStatus::Unknown) => {
                        return Err(format!(
                            "Cannot mark {selected_label} as pass: '{}' is unknown. Use 'insufficient_evidence'.",
                            metric.label
                        ));
                    }
                    _ => {}
                }
            }
        }
    } else if decision == Decision::Hold && strict_new_call {
        let has_unmet_cell = metrics.iter().any(|m| {
            m.role != Some(MetricRole::Context)
                && m.cells
                    .iter()
                    .any(|c| matches!(c.status, Some(CellStatus::Failed | CellStatus::NotRun)))
        });
        if blockers.is_empty() && !has_unmet_cell {
            return Err(
                "Hold requires at least one concrete blocker or an unmet/not-run required check. A 'pass' decision only records qualification or recommendation — it does not authorize or trigger deployment."
                    .into(),
            );
        }
    }

    Ok(DecisionBrief {
        decision,
        selected_candidate_id,
        takeaway,
        provenance,
        candidates,
        metrics,
        blockers,
        unknowns,
    })
}
