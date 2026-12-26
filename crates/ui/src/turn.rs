//! One assistant message as ordered steps: thinking, tool calls and text,
//! in the order they streamed.
//!
//! The session doc keeps a message's parts in stream order (`parts` on the
//! message view). Consecutive parts of one kind fold into one step: text
//! parts (the doc splits long text into continuation parts), thinking parts,
//! and tool calls ("Ran 2 tools"). Live deltas extend the last step of their
//! kind or start a new one; a later doc push is matched step by step (the
//! n-th text step to the n-th text step), so live text that is ahead of the
//! doc is kept and text after a tool never merges into the text before it.

use crate::markdown::{MessageBlockState, ToolEntry, TranscriptBlock};

/// One step of an assistant message.
#[derive(Debug, Clone)]
pub enum Step {
    /// Answer text, parsed into markdown rows in the background.
    Text(MessageBlockState),
    /// Thinking, folded into one row.
    Reasoning(String),
    /// Consecutive tool calls, folded into one row.
    Tools(Vec<ToolEntry>),
    /// A spawned subagent: an indicator row that opens its session.
    Subagent {
        subagent_id: String,
        name: String,
        state: String,
        summary: String,
    },
    Rich { id: String, spec: std::sync::Arc<serde_json::Value> },
    DecisionBrief {
        id: String,
        brief: std::sync::Arc<keel_proto::mcp::decision_brief::DecisionBrief>,
    },
    Chart {
        id: String,
        chart: crate::chart::Chart,
    },
    /// Choice buttons the engine's generative UI added (a `ui` part).
    Choices {
        id: String,
        choices: crate::choices::Choices,
    },
    /// A test result card the engine's generative UI added (a `ui` part).
    Tests {
        id: String,
        run: crate::test_run::TestRun,
    },
    /// A merge request card the engine's generative UI added (a `ui` part).
    Mr {
        id: String,
        card: crate::mr_card::MrCard,
    },
    /// The turn's changed files the engine's generative UI added (a `ui` part).
    Files {
        id: String,
        card: crate::file_changes::FileChanges,
    },
    /// Shell blocks to give a Run button, by their text (a `ui` part).
    Commands(Vec<(String, crate::runnable::Run)>),
    /// Numbered steps the engine's generative UI added (a `ui` part).
    Steps {
        id: String,
        steps: crate::steps::Steps,
    },
    /// One sentence pulled out of the reply (a `ui` part).
    Callout {
        id: String,
        callout: crate::callout::Callout,
    },
    /// Side-by-side claims (a `ui` part).
    Compare {
        id: String,
        columns: Vec<crate::compare::Column>,
    },
    /// A box drawing (a `ui` part).
    Diagram { id: String, flow: crate::flow::Flow },
    /// An approvable plan card (a `ui` part with `component: "plan"`).
    PlanCard { id: String, plan: crate::plan::Plan },
    /// Inline image gallery the engine's generative UI added (a `ui` part with `component: "images"`).
    Images { id: String, paths: Vec<String> },
    /// A verified local frame reference persisted as a UI part.
    DesignFrame {
        id: String,
        tag: crate::frame_tag::FrameTag,
    },
    ToolOutcomeSummary(keel_proto::ToolOutcomeCounts),
    /// The agent's plan (a `plan` part); one per message, replaced whole.
    Plan(Vec<crate::trace::PlanItem>),
}

/// A step as the session doc has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocStep {
    Text(String),
    Reasoning(String),
    Tools(Vec<ToolEntry>),
    Subagent {
        subagent_id: String,
        name: String,
        state: String,
        summary: String,
    },
    Rich { id: String, spec: std::sync::Arc<serde_json::Value> },
    DecisionBrief {
        id: String,
        brief: std::sync::Arc<keel_proto::mcp::decision_brief::DecisionBrief>,
    },
    Chart {
        id: String,
        chart: crate::chart::Chart,
    },
    Choices {
        id: String,
        choices: crate::choices::Choices,
    },
    Tests {
        id: String,
        run: crate::test_run::TestRun,
    },
    Mr {
        id: String,
        card: crate::mr_card::MrCard,
    },
    Files {
        id: String,
        card: crate::file_changes::FileChanges,
    },
    Commands(Vec<(String, crate::runnable::Run)>),
    Steps {
        id: String,
        steps: crate::steps::Steps,
    },
    Callout {
        id: String,
        callout: crate::callout::Callout,
    },
    Compare {
        id: String,
        columns: Vec<crate::compare::Column>,
    },
    Diagram {
        id: String,
        flow: crate::flow::Flow,
    },
    PlanCard {
        id: String,
        plan: crate::plan::Plan,
    },
    Images {
        id: String,
        paths: Vec<String>,
    },
    DesignFrame {
        id: String,
        tag: crate::frame_tag::FrameTag,
    },
    ToolOutcomeSummary(keel_proto::ToolOutcomeCounts),
    Plan(Vec<crate::trace::PlanItem>),
}

/// Parse id of a message's `ordinal`-th text step. Its rows are
/// `{message_id}#t{ordinal}#{block}`.
pub fn text_id(message_id: &str, ordinal: usize) -> String {
    format!("{message_id}#t{ordinal}")
}

/// A message view's text: its text parts in order (the engine sends no
/// top-level copy); a `text` field, if an older engine sent one.
pub fn view_text(view: &serde_json::Value) -> Option<String> {
    if let Some(text) = view.get("text").and_then(|v| v.as_str()) {
        return Some(text.to_string());
    }
    let parts = view.get("parts")?.as_array()?;
    Some(
        parts
            .iter()
            .filter(|p| p.get("kind").and_then(|k| k.as_str()) == Some("text"))
            .filter_map(|p| p.get("body").and_then(|b| b.as_str()))
            .collect(),
    )
}

/// Applies one message push frame to the view kept for that message.
///
/// The engine sends a message whole once per subscription, then only what
/// changed (`keel_engine` `push.rs`): `parts_from` keeps that many parts,
/// `body_from` appends the first incoming part's body to part `parts_from`,
/// and `parts_len` is the count afterwards. A frame without `parts_from` is a
/// whole view from an older engine. `None` when the frame does not fit the
/// stored view (it is dropped; the next whole push repairs it).
pub fn apply_message_frame(
    stored: Option<serde_json::Value>,
    frame: &serde_json::Value,
) -> Option<serde_json::Value> {
    use serde_json::Value;
    let Some(from) = frame.get("parts_from").and_then(Value::as_u64) else {
        return Some(frame.clone());
    };
    let from = from as usize;
    let body_from = frame
        .get("body_from")
        .and_then(Value::as_u64)
        .map(|b| b as usize);
    let mut view = match stored {
        Some(view) if view.get("parts").is_some_and(Value::is_array) => view,
        _ if from == 0 && body_from.is_none() => serde_json::json!({ "parts": [] }),
        _ => return None,
    };
    let incoming = frame.get("parts")?.as_array()?;
    let parts = view.get_mut("parts")?.as_array_mut()?;
    let mut rest = incoming.iter();
    if let Some(offset) = body_from {
        let more = rest.next()?.get("body")?.as_str()?;
        let target = parts.get_mut(from)?;
        let Some(Value::String(body)) = target.get_mut("body") else {
            return None;
        };
        if body.len() != offset {
            return None;
        }
        body.push_str(more);
        parts.truncate(from + 1);
    } else {
        if parts.len() < from {
            return None;
        }
        parts.truncate(from);
    }
    parts.extend(rest.cloned());
    if Some(parts.len() as u64) != frame.get("parts_len").and_then(Value::as_u64) {
        return None;
    }
    for key in ["id", "role", "bot_id", "created_at", "attachments"] {
        if let Some(value) = frame.get(key) {
            view[key] = value.clone();
        }
    }
    Some(view)
}

/// Steps from a message view. Uses the ordered `parts` array; a view from an
/// engine without it falls back to thinking, tools, then text.
pub fn doc_steps(view: &serde_json::Value) -> Vec<DocStep> {
    let mut out: Vec<DocStep> = Vec::new();
    let Some(parts) = view.get("parts").and_then(|v| v.as_array()) else {
        let s = |k: &str| {
            view.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let reasoning = s("reasoning");
        if !reasoning.is_empty() {
            out.push(DocStep::Reasoning(reasoning));
        }
        let tools = ToolEntry::parse_list(view);
        if !tools.is_empty() {
            out.push(DocStep::Tools(tools));
        }
        let text = s("text");
        if !text.is_empty() {
            out.push(DocStep::Text(text));
        }
        return out;
    };
    for part in parts {
        let s = |k: &str| {
            part.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        match s("kind").as_str() {
            "text" => {
                let body = s("body");
                match out.last_mut() {
                    Some(DocStep::Text(text)) => text.push_str(&body),
                    _ if body.is_empty() => {}
                    _ => out.push(DocStep::Text(body)),
                }
            }
            "reasoning" => {
                let body = s("body");
                match out.last_mut() {
                    Some(DocStep::Reasoning(text)) => text.push_str(&body),
                    _ if body.is_empty() => {}
                    _ => out.push(DocStep::Reasoning(body)),
                }
            }
            "tool" => {
                let tool = ToolEntry::from_json(part);
                // A Keel UI call is the card below it, not a second row.
                // Keep retired stats calls out of the trace when reopening older chats.
                if keel_proto::is_ui_tool(&tool.name)
                    || keel_proto::mcp::is_retired_ui_tool(&tool.name)
                {
                    continue;
                }
                // A question's receipt is a row of its own: never folded
                // into the tools around it.
                match out.last_mut() {
                    Some(DocStep::Tools(tools))
                        if !tool.is_receipt() && !tools.iter().any(ToolEntry::is_receipt) =>
                    {
                        tools.push(tool)
                    }
                    _ => out.push(DocStep::Tools(vec![tool])),
                }
            }
            "plan" => {
                let entries = part
                    .get("entries")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|e| {
                        let text = |k: &str| {
                            e.get(k)
                                .and_then(|v| v.as_str())
                                .filter(|v| !v.is_empty())
                                .map(str::to_string)
                        };
                        Some(crate::trace::PlanItem {
                            content: text("content")?,
                            status: text("status").unwrap_or_else(|| "pending".into()),
                            priority: text("priority"),
                        })
                    })
                    .collect::<Vec<_>>();
                if !entries.is_empty() {
                    out.push(DocStep::Plan(entries));
                }
            }
            "subagent" => {
                let step = DocStep::Subagent {
                    subagent_id: s("subagent_id"),
                    name: s("name"),
                    state: s("state"),
                    summary: s("summary"),
                };
                out.push(step)
            }
            "tool_outcome_summary"
                if view.get("role").and_then(|v| v.as_str()) == Some("assistant") =>
            {
                // A generative card, text, or tool output cannot produce this
                // native part. Malformed or empty historical rows stay hidden.
                if let Ok(counts) =
                    serde_json::from_value::<keel_proto::ToolOutcomeCounts>(part.clone())
                    && !counts.is_empty()
                {
                    out.push(DocStep::ToolOutcomeSummary(counts));
                }
            }
            "ui" => {
                let spec = part.get("spec").unwrap_or(&serde_json::Value::Null);
                if spec["component"] == "decision_brief" {
                    if view.get("role").and_then(|v| v.as_str()) != Some("assistant") {
                        continue;
                    }
                    match keel_proto::mcp::decision_brief::parse(spec) {
                        Ok(brief) => out.push(DocStep::DecisionBrief {
                            id: s("id"),
                            brief: std::sync::Arc::new(brief),
                        }),
                        Err(_) => out.push(DocStep::Text(
                            "This decision brief can’t be displayed in this version of Keel.".into(),
                        )),
                    }
                } else if spec["component"] == "composition" {
                    // A restored document is not a fresh tool call. Check the entire
                    // stored tree once at projection, never per painted card/frame.
                    if view.get("role").and_then(|v| v.as_str()) == Some("user") {
                        continue;
                    }
                    if keel_proto::mcp::composition::validate_spec(spec).is_ok() {
                        out.push(DocStep::Rich { id: s("id"), spec: std::sync::Arc::new(spec.clone()) });
                    } else {
                        // Do not render a partial tree or echo unvalidated fields.
                        out.push(DocStep::Text("This answer layout can’t be displayed in this version of Keel.".into()));
                    }
                } else if matches!(spec["component"].as_str(), Some("model" | "video" | "statistics" | "table" | "dashboard")) {
                    out.push(DocStep::Rich { id: s("id"), spec: std::sync::Arc::new(spec.clone()) });
                } else if let Some(chart) = crate::chart::Chart::from_spec(spec) {
                    out.push(DocStep::Chart { id: s("id"), chart });
                } else if let Some(choices) = crate::choices::Choices::from_spec(spec) {
                    out.push(DocStep::Choices {
                        id: s("id"),
                        choices,
                    });
                } else if let Some(run) = crate::test_run::TestRun::from_spec(spec) {
                    out.push(DocStep::Tests { id: s("id"), run });
                } else if let Some(card) = crate::mr_card::MrCard::from_spec(spec) {
                    out.push(DocStep::Mr { id: s("id"), card });
                } else if let Some(card) = crate::file_changes::FileChanges::from_spec(spec) {
                    out.push(DocStep::Files { id: s("id"), card });
                } else if let Some(items) = crate::runnable::from_spec(spec) {
                    out.push(DocStep::Commands(items));
                } else if let Some(steps) = crate::steps::Steps::from_spec(spec) {
                    out.push(DocStep::Steps { id: s("id"), steps });
                } else if let Some(callout) = crate::callout::Callout::from_spec(spec) {
                    out.push(DocStep::Callout {
                        id: s("id"),
                        callout,
                    });
                } else if let Some(columns) = crate::compare::from_spec(spec) {
                    out.push(DocStep::Compare {
                        id: s("id"),
                        columns,
                    });
                } else if let Some(flow) = crate::flow::Flow::from_spec(spec) {
                    out.push(DocStep::Diagram { id: s("id"), flow });
                } else if let Some(plan) = crate::plan::Plan::from_spec(spec) {
                    out.push(DocStep::PlanCard { id: s("id"), plan });
                } else if let Some(paths) = parse_images_spec(spec) {
                    out.push(DocStep::Images { id: s("id"), paths });
                } else if view.get("role").and_then(|v| v.as_str()) != Some("user")
                    && let Some(tag) = crate::frame_tag::FrameTag::from_spec(spec)
                {
                    let id = s("id");
                    if !id.is_empty() {
                        out.push(DocStep::DesignFrame { id, tag });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn parse_images_spec(spec: &serde_json::Value) -> Option<Vec<String>> {
    if spec.get("component").and_then(|v| v.as_str()) != Some("images") {
        return None;
    }
    let root = spec.get("root").and_then(|v| v.as_str()).unwrap_or("");
    let paths: Vec<String> = spec
        .get("paths")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
        .map(|p| {
            let path = std::path::Path::new(p);
            if !path.is_absolute() && !root.is_empty() {
                let joined = std::path::Path::new(root).join(path);
                if joined.is_file() {
                    return joined.to_string_lossy().into_owned();
                }
            }
            p.to_string()
        })
        .collect();
    (!paths.is_empty()).then_some(paths)
}

fn kind(step: &Step) -> u8 {
    match step {
        Step::Text(_) => 0,
        Step::Reasoning(_) => 1,
        Step::Tools(_) => 2,
        Step::Subagent { .. } => 3,
        Step::Chart { .. } => 4,
        Step::Choices { .. } => 5,
        Step::Tests { .. } => 6,
        Step::Mr { .. } => 7,
        Step::Files { .. } => 8,
        Step::Commands(_) => 9,
        Step::Plan(_) => 10,
        Step::Steps { .. } => 11,
        Step::Callout { .. } => 12,
        Step::Compare { .. } => 13,
        Step::Diagram { .. } => 14,
        Step::PlanCard { .. } => 15,
        Step::Images { .. } => 16,
        Step::DesignFrame { .. } => 17,
        Step::ToolOutcomeSummary(_) => 18,
        Step::Rich { .. } => 19,
        Step::DecisionBrief { .. } => 20,
    }
}

fn text_count(steps: &[Step]) -> usize {
    steps.iter().filter(|s| matches!(s, Step::Text(_))).count()
}

/// Replace `old` with the doc's steps, keeping parse progress and any live
/// text or thinking the doc has not caught up to. Steps pair up by kind and
/// ordinal. Live steps past the doc's (it lags the stream) stay at the end.
pub fn merge_doc(message_id: &str, old: Vec<Step>, doc: Vec<DocStep>) -> Vec<Step> {
    // Old steps by kind, in order.
    let mut by_kind: [std::collections::VecDeque<Step>; 21] = Default::default();
    for step in old {
        by_kind[kind(&step) as usize].push_back(step);
    }
    let mut out: Vec<Step> = Vec::with_capacity(doc.len());
    for step in doc {
        out.push(match step {
            DocStep::Text(text) => {
                let ordinal = text_count(&out);
                let mut state = match by_kind[0].pop_front() {
                    Some(Step::Text(state)) if state.message_id == text_id(message_id, ordinal) => {
                        state
                    }
                    _ => MessageBlockState::new(text_id(message_id, ordinal)),
                };
                state.set_text(&text);
                Step::Text(state)
            }
            DocStep::Reasoning(body) => match by_kind[1].pop_front() {
                Some(Step::Reasoning(live))
                    if live.len() > body.len() && live.starts_with(&body) =>
                {
                    Step::Reasoning(live)
                }
                _ => Step::Reasoning(body),
            },
            DocStep::Tools(tools) => {
                by_kind[2].pop_front();
                Step::Tools(tools)
            }
            DocStep::Subagent {
                subagent_id,
                name,
                state,
                summary,
            } => {
                by_kind[3].pop_front();
                Step::Subagent {
                    subagent_id,
                    name,
                    state,
                    summary,
                }
            }
            DocStep::Rich { id, spec } => {
                by_kind[19].pop_front();
                Step::Rich { id, spec }
            }
            DocStep::DecisionBrief { id, brief } => {
                by_kind[20].pop_front();
                Step::DecisionBrief { id, brief }
            }
            DocStep::Chart { id, chart } => {
                by_kind[4].pop_front();
                Step::Chart { id, chart }
            }
            DocStep::Choices { id, choices } => {
                by_kind[5].pop_front();
                Step::Choices { id, choices }
            }
            DocStep::Tests { id, run } => {
                by_kind[6].pop_front();
                Step::Tests { id, run }
            }
            DocStep::Mr { id, card } => {
                by_kind[7].pop_front();
                Step::Mr { id, card }
            }
            DocStep::Files { id, card } => {
                by_kind[8].pop_front();
                Step::Files { id, card }
            }
            DocStep::Plan(entries) => {
                by_kind[10].pop_front();
                Step::Plan(entries)
            }
            DocStep::Commands(items) => {
                by_kind[9].pop_front();
                Step::Commands(items)
            }
            DocStep::Steps { id, steps } => {
                by_kind[11].pop_front();
                Step::Steps { id, steps }
            }
            DocStep::Callout { id, callout } => {
                by_kind[12].pop_front();
                Step::Callout { id, callout }
            }
            DocStep::Compare { id, columns } => {
                by_kind[13].pop_front();
                Step::Compare { id, columns }
            }
            DocStep::Diagram { id, flow } => {
                by_kind[14].pop_front();
                Step::Diagram { id, flow }
            }
            DocStep::PlanCard { id, plan } => {
                by_kind[15].pop_front();
                Step::PlanCard { id, plan }
            }
            DocStep::Images { id, paths } => {
                by_kind[16].pop_front();
                Step::Images { id, paths }
            }
            DocStep::DesignFrame { id, tag } => {
                by_kind[17].pop_front();
                Step::DesignFrame { id, tag }
            }
            DocStep::ToolOutcomeSummary(counts) => {
                by_kind[18].pop_front();
                Step::ToolOutcomeSummary(counts)
            }
        });
    }
    // Live-only text and thinking (tools, subagents and charts only ever come from the doc).
    let [texts, reasonings, ..] = by_kind;
    for step in reasonings.into_iter().chain(texts) {
        // A live step the doc already holds (a driver that glued it onto an
        // earlier part) is not shown twice.
        let held = |live: &str| {
            let live = live.trim();
            !live.is_empty()
                && out.iter().any(|step| match step {
                    Step::Text(state) => state.full_text.contains(live),
                    Step::Reasoning(body) => body.contains(live),
                    _ => false,
                })
        };
        match step {
            Step::Text(state) if held(&state.full_text) => {}
            Step::Reasoning(body) if held(&body) => {}
            Step::Text(state) => {
                let ordinal = text_count(&out);
                let state = if state.message_id == text_id(message_id, ordinal) {
                    state
                } else {
                    let mut fresh = MessageBlockState::new(text_id(message_id, ordinal));
                    fresh.full_text = state.full_text;
                    fresh
                };
                out.push(Step::Text(state));
            }
            other => out.push(other),
        }
    }
    out
}

/// A live text delta: extends the last step when it is text (and no tool
/// started since), else starts a new text step. Returns nothing; the caller
/// marks the message for parsing.
pub fn push_text(steps: &mut Vec<Step>, message_id: &str, delta: &str, new_step: bool) {
    let end = stream_end(steps);
    if !new_step && let Some(Step::Text(state)) = steps[..end].last_mut() {
        state.full_text.push_str(delta);
        return;
    }
    let mut state = MessageBlockState::new(text_id(message_id, text_count(steps)));
    state.full_text.push_str(delta);
    steps.push(Step::Text(state));
}

impl Step {
    /// Generative UI the engine added, rather than streamed text or tools.
    fn is_generated(&self) -> bool {
        matches!(
            self,
            Step::Rich { .. }
                | Step::DecisionBrief { .. }
                | Step::Chart { .. }
                | Step::Choices { .. }
                | Step::Tests { .. }
                | Step::Mr { .. }
                | Step::Files { .. }
                | Step::Commands(_)
                | Step::Steps { .. }
                | Step::Callout { .. }
                | Step::Compare { .. }
                | Step::Diagram { .. }
                | Step::PlanCard { .. }
                | Step::Images { .. }
                | Step::DesignFrame { .. }
                | Step::ToolOutcomeSummary(_)
        )
    }
}

/// Where live deltas go: before any trailing generative UI, which can land
/// while the reply still streams.
fn stream_end(steps: &[Step]) -> usize {
    steps
        .iter()
        .rposition(|step| !step.is_generated())
        .map_or(0, |ix| ix + 1)
}

/// A live thinking delta: extends the last step when it is thinking, else
/// starts a new one.
pub fn push_reasoning(steps: &mut Vec<Step>, delta: &str, new_step: bool) {
    let end = stream_end(steps);
    if !new_step && let Some(Step::Reasoning(body)) = steps[..end].last_mut() {
        body.push_str(delta);
        return;
    }
    steps.push(Step::Reasoning(delta.to_string()));
}

/// Append one message's rows to a turn's rows, in step order. A tool step
/// right after another tool row (also across messages of one turn) joins
/// that group. `expanded` says whether a folded row id is open.
/// True when the message's callout says nothing its text doesn't: the
/// reply, all of it, is that one sentence. Compared loosely (whitespace,
/// case, a closing period), so a callout that adds a point still shows.
fn repeats_reply(steps: &[Step]) -> bool {
    let plain = |text: &str| {
        let words = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        words.trim_end_matches(['.', '!']).to_string()
    };
    let reply = plain(
        &steps
            .iter()
            .filter_map(|step| {
                if let Step::Text(text) = step {
                    Some(text.full_text.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    );
    !reply.is_empty()
        && steps.iter().any(
            |step| matches!(step, Step::Callout { callout, .. } if plain(&callout.text) == reply),
        )
}

/// The header over a run of two or more subagents starting at `steps[0]`:
/// open while any of them runs, unless the user chose (`{id}=1` / `=0`).
fn subagent_group(
    message_id: &str,
    steps: &[Step],
    expanded: &dyn Fn(&str) -> bool,
) -> Option<TranscriptBlock> {
    let states: Vec<&str> = steps
        .iter()
        .map_while(|step| match step {
            Step::Subagent { state, .. } => Some(state.as_str()),
            _ => None,
        })
        .collect();
    if states.len() < 2 {
        return None;
    }
    let Step::Subagent { subagent_id, .. } = &steps[0] else {
        return None;
    };
    let id = format!("{message_id}#subs-{subagent_id}");
    let mut counts = crate::subagent_state::ChildCounts::default();
    for state in states { counts.add(crate::subagent_state::ChildState::parse(state)); }
    let open = match (expanded(&format!("{id}=1")), expanded(&format!("{id}=0"))) {
        (true, _) => true,
        (_, true) => false,
        _ => counts.live(),
    };
    Some(TranscriptBlock::SubagentGroup {
        id,
        counts,
        expanded: open,
    })
}

/// Attach runnable commands declared anywhere in the turn (`Step::Commands`)
/// to matching fenced code blocks across all messages in that turn.
/// Models sometimes call `show_commands` in one assistant message before
/// emitting the fenced block in the next message of the same turn.
pub fn attach_runs(runs: &[&(String, crate::runnable::Run)], rows: &mut [TranscriptBlock]) {
    if runs.is_empty() {
        return;
    }
    for row in rows {
        if let TranscriptBlock::Code { content, run, .. } = row
            && run.is_none()
            && let Some((_, found)) = runs.iter().find(|(text, _)| text == content.trim())
        {
            *run = Some(found.clone());
        }
    }
}

pub fn push_rows(
    message_id: &str,
    steps: &[Step],
    expanded: &dyn Fn(&str) -> bool,
    out: &mut Vec<TranscriptBlock>,
) {
    let (mut reasoning_ix, mut tools_ix) = (0usize, 0usize);
    let mut placed: Vec<&String> = Vec::new();
    let mut frame_tags: Vec<crate::frame_tag::FrameTag> = Vec::new();
    let mut tool_outcomes = None;
    let runs: Vec<&(String, crate::runnable::Run)> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Commands(items) => Some(items.iter()),
            _ => None,
        })
        .flatten()
        .collect();
    let charts: Vec<(&String, &crate::chart::Chart)> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Chart { id, chart } => Some((id, chart)),
            _ => None,
        })
        .collect();
    let folded = fold_allowed(steps);
    // Subagents started together sit under one header; closed, it hides them.
    let mut subagents_open = true;
    for (ix, step) in steps.iter().enumerate() {
        match step {
            Step::Text(state) => {
                let blocks = state.all_blocks();
                for mut block in blocks {
                    // A shell block the engine marked runnable gets its Run.
                    if let TranscriptBlock::Code { content, run, .. } = &mut block
                        && let Some((_, found)) =
                            runs.iter().find(|(text, _)| text == content.trim())
                    {
                        *run = Some(found.clone());
                    }
                    if let TranscriptBlock::Table { header, rows, .. } = &block {
                        let header: Vec<&str> =
                            header.iter().map(|cell| cell.text.as_str()).collect();
                        let rows: Vec<Vec<&str>> = rows
                            .iter()
                            .map(|row| row.iter().map(|cell| cell.text.as_str()).collect())
                            .collect();
                        if let Some(&(id, chart)) = charts
                            .iter()
                            .find(|(id, chart)| !placed.contains(id) && chart.is_of(&header, &rows))
                        {
                            placed.push(id);
                            let id = format!("{message_id}#ui-{id}");
                            out.push(TranscriptBlock::Chart {
                                id,
                                chart: chart.clone(),
                                replaces: Some(Box::new(block)),
                            });
                            continue;
                        }
                    }
                    if let TranscriptBlock::Shots { id, paths } = block {
                        push_reply_shots(out, id, paths);
                        continue;
                    }
                    out.push(block);
                }
            }
            Step::Images { id, paths } => {
                push_reply_shots(out, format!("{message_id}#ui-{id}"), paths.clone());
            }
            Step::DesignFrame { tag, .. } => tag.clone().push_into(&mut frame_tags),
            Step::ToolOutcomeSummary(counts) => tool_outcomes = Some(*counts),
            Step::Subagent {
                subagent_id,
                name,
                state,
                summary,
            } => {
                let starts_run = ix == 0 || !matches!(steps[ix - 1], Step::Subagent { .. });
                if starts_run {
                    subagents_open = true;
                    if let Some(group) = subagent_group(message_id, &steps[ix..], expanded) {
                        if let TranscriptBlock::SubagentGroup { expanded, .. } = &group {
                            subagents_open = *expanded;
                        }
                        out.push(group);
                    }
                }
                if !subagents_open {
                    continue;
                }
                let id = format!("{message_id}#sub-{subagent_id}");
                out.push(TranscriptBlock::Subagent {
                    id,
                    subagent_id: subagent_id.clone(),
                    name: name.clone(),
                    state: state.clone(),
                    summary: summary.clone(),
                });
            }
            Step::Choices { id, choices } => {
                out.push(TranscriptBlock::Choices {
                    id: format!("{message_id}#ui-{id}"),
                    choices: choices.clone(),
                });
            }
            Step::Tests { id, run } => {
                out.push(TranscriptBlock::Tests {
                    id: format!("{message_id}#ui-{id}"),
                    run: run.clone(),
                });
            }
            Step::Commands(_) => {}
            Step::Plan(entries) => {
                let id = format!("{message_id}#plan");
                let live = entries
                    .iter()
                    .any(|e| matches!(e.status.as_str(), "in_progress" | "inProgress" | "running"));
                let expanded = match (expanded(&format!("{id}=1")), expanded(&format!("{id}=0"))) {
                    (true, _) => Some(true),
                    (_, true) => Some(false),
                    _ => None,
                };
                out.push(TranscriptBlock::Plan {
                    id,
                    entries: entries.clone(),
                    live,
                    expanded,
                });
            }
            Step::Files { id, card } => {
                let row_id = format!("{message_id}#ui-{id}");
                out.push(TranscriptBlock::FileChanges {
                    id: row_id.clone(),
                    card: card.clone(),
                    expanded: expanded(&row_id),
                });
            }
            Step::Mr { id, card } => {
                out.push(TranscriptBlock::MrCard {
                    id: format!("{message_id}#ui-{id}"),
                    card: card.clone(),
                    message_id: message_id.to_string(),
                    part_id: id.clone(),
                });
            }
            Step::Steps { id, steps } => {
                if steps.kind == crate::steps::StepKind::Guide {
                    out.push(TranscriptBlock::Steps {
                        id: format!("{message_id}#ui-{id}"),
                        steps: steps.clone(),
                    });
                }
            }
            // A callout that is the whole reply would show the same sentence twice.
            Step::Callout { .. } if repeats_reply(steps) => {}
            Step::Callout { id, callout } => {
                out.push(TranscriptBlock::Callout {
                    id: format!("{message_id}#ui-{id}"),
                    callout: callout.clone(),
                });
            }
            Step::Compare { id, columns } => {
                out.push(TranscriptBlock::Compare {
                    id: format!("{message_id}#ui-{id}"),
                    columns: columns.clone(),
                });
            }
            Step::Diagram { id, flow } => {
                out.push(flow.block(format!("{message_id}#ui-{id}")));
            }
            Step::PlanCard { id, plan } => {
                out.push(TranscriptBlock::PlanCard {
                    id: format!("{message_id}#ui-{id}"),
                    plan: plan.clone(),
                });
            }
            Step::Rich { id, spec } => out.push(TranscriptBlock::Rich {
                id: format!("{message_id}#ui-{id}"),
                spec: spec.clone(),
            }),
            Step::DecisionBrief { id, brief } => out.push(TranscriptBlock::DecisionBrief {
                id: format!("{message_id}#ui-{id}"),
                brief: brief.clone(),
            }),
            // Placed where its table was; one whose table isn't found goes last.
            Step::Chart { id, chart } => {
                if !placed.contains(&id) {
                    out.push(TranscriptBlock::Chart {
                        id: format!("{message_id}#ui-{id}"),
                        chart: chart.clone(),
                        replaces: None,
                    });
                }
            }
            Step::Reasoning(body) => {
                let id = format!("{message_id}#reasoning{reasoning_ix}");
                reasoning_ix += 1;
                if body.trim().is_empty() {
                    continue;
                }
                // Thinking right after thinking (two parts, or across the
                // turn's messages) is one Thought row.
                if let Some(TranscriptBlock::Reasoning { content, .. }) = out.last_mut() {
                    let more = body.trim();
                    if !content.contains(more) {
                        content.push_str("\n\n");
                        content.push_str(more);
                    }
                    continue;
                }
                out.push(TranscriptBlock::Reasoning {
                    expanded: expanded(&id),
                    id,
                    content: body.trim().to_string(),
                });
            }
            Step::Tools(tools) => {
                let id = format!("{message_id}#tools{tools_ix}");
                tools_ix += 1;
                if tools.is_empty() {
                    continue;
                }
                // The receipt of an allowed call is folded into the call
                // itself (tagged below), not a row after the group.
                if tools.iter().all(|t| folded.receipts.contains(&t.tool_id)) {
                    continue;
                }
                let tagged: Vec<ToolEntry>;
                let tools = if tools.iter().any(|t| folded.allowed.contains_key(&t.tool_id)) {
                    tagged = tools
                        .iter()
                        .map(|t| ToolEntry {
                            allowed: folded.allowed.get(&t.tool_id).copied().or(t.allowed),
                            ..t.clone()
                        })
                        .collect();
                    &tagged
                } else {
                    tools
                };
                if tools.iter().any(ToolEntry::is_receipt) {
                    let id = format!("{message_id}#receipt-{}", tools[0].tool_id);
                    out.push(TranscriptBlock::ToolGroup {
                        expanded: expanded(&id),
                        id,
                        tools: tools.clone(),
                        overrides: Vec::new(),
                    });
                    continue;
                }
                let images: Vec<String> = tools
                    .iter()
                    .flat_map(|t| t.images.iter().cloned())
                    .collect();
                // A run of tools folds into the group before it; its
                // screenshots join that group's (visible) image row.
                let len = out.len();
                let shots_after_group = len >= 2
                    && matches!(out[len - 1], TranscriptBlock::Shots { .. })
                    && matches!(&out[len - 2], TranscriptBlock::ToolGroup { tools, .. } if !tools.iter().any(ToolEntry::is_receipt));
                if shots_after_group {
                    if let TranscriptBlock::ToolGroup { tools: group, .. } = &mut out[len - 2] {
                        group.extend(tools.iter().cloned());
                    }
                    if let TranscriptBlock::Shots { paths, .. } = &mut out[len - 1] {
                        paths.extend(images);
                    }
                    continue;
                }
                if let Some(TranscriptBlock::ToolGroup {
                    tools: group,
                    id: group_id,
                    overrides,
                    ..
                }) = out.last_mut()
                    && !group.iter().any(ToolEntry::is_receipt)
                {
                    overrides.extend(line_overrides(group_id, tools, expanded));
                    group.extend(tools.iter().cloned());
                    if !images.is_empty() {
                        let id = format!("{group_id}#shots");
                        out.push(TranscriptBlock::Shots { id, paths: images });
                    }
                    continue;
                }
                let shots = format!("{id}#shots");
                let overrides = line_overrides(&id, tools, expanded);
                out.push(TranscriptBlock::ToolGroup {
                    expanded: expanded(&id),
                    id,
                    tools: tools.clone(),
                    overrides,
                });
                if !images.is_empty() {
                    out.push(TranscriptBlock::Shots {
                        id: shots,
                        paths: images,
                    });
                }
            }
        }
    }
    if !frame_tags.is_empty() {
        // Old history can contain frame references between tool and text
        // parts. Present them as deliverables after this reply either way.
        out.push(TranscriptBlock::DesignFrames {
            id: format!("{message_id}#ui-design-frames"),
            tags: frame_tags,
        });
    }
    if let Some(counts) = tool_outcomes {
        if !counts.verification.is_empty() {
            out.push(TranscriptBlock::ToolOutcomeSummary {
                id: format!("{message_id}#verification"),
                label: verification_label(counts.verification),
            });
        }
    }
}

fn verification_label(counts: keel_proto::VerificationCounts) -> String {
    let outcomes = [
        (counts.passed, "reported pass"),
        (counts.failed, "reported failure"),
        (counts.zero, "ran zero tests"),
        (counts.not_run, "not run"),
        (counts.unknown, "unconfirmed"),
        (counts.stale, "before or during a write attempt"),
    ];
    let pieces: Vec<_> = outcomes
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect();
    format!("Test commands: {}", pieces.join(" · "))
}

/// Turn plain, unambiguous text in the final reply into native frame links.
/// Bold/italic survive: split at existing style boundaries rather than replacing
/// Markdown. No user, tool, quote, code, table, or existing link is rewritten.
pub(crate) fn attach_reply_frame_links(
    rows: &mut [TranscriptBlock],
    tags: Vec<crate::frame_tag::FrameTag>,
) -> Vec<crate::frame_tag::FrameTag> {
    if tags.is_empty() {
        return tags;
    }
    let mut attached = vec![false; tags.len()];
    for row in rows {
        match row {
            TranscriptBlock::Paragraph { content, spans, .. }
            | TranscriptBlock::Heading { content, spans, .. } => {
                attach_frame_names(content, spans, &tags, &mut attached);
            }
            TranscriptBlock::List { items, .. } => {
                for item in items {
                    attach_frame_names(&item.text, &mut item.spans, &tags, &mut attached);
                }
            }
            _ => {}
        }
    }
    tags.into_iter()
        .zip(attached)
        .filter_map(|(tag, used)| (!used).then_some(tag))
        .collect()
}

fn attach_frame_names(
    text: &str,
    spans: &mut Vec<crate::markdown::InlineSpan>,
    tags: &[crate::frame_tag::FrameTag],
    attached: &mut [bool],
) {
    use crate::markdown::InlineSpan;
    if attached.iter().all(|used| *used) {
        return;
    }
    let mut excluded: Vec<_> = spans
        .iter()
        .filter(|span| span.style.code || span.link.is_some() || span.frame_link.is_some())
        .map(|span| span.range.clone())
        .collect();
    // Bare URI/path destinations can become native file/link chips in the
    // renderer even when there is no explicit Markdown link span.
    let mut rest = text;
    while let Some(token) = rest.split_whitespace().next() {
        let start = text.len() - rest.len() + rest.find(token).unwrap_or(0);
        let end = start + token.len();
        if token.contains("://") || crate::transcript::looks_like_file_path(token, false).is_some() {
            excluded.push(start..end);
        }
        rest = &text[end..];
    }
    // Reserve every match, including repeats, before selecting one occurrence:
    // otherwise a repeated longer frame name could link to a shorter name.
    let links: Vec<_> = crate::frame_tag::find_plain_frame_tags(text, tags, &excluded)
        .into_iter()
        .filter(|(_, ix)| !std::mem::replace(&mut attached[*ix], true))
        .collect();
    if links.is_empty() {
        return;
    }
    let mut edges = Vec::with_capacity((spans.len() + links.len()) * 2);
    for range in spans.iter().map(|span| &span.range).chain(links.iter().map(|(range, _)| range)) {
        edges.extend([range.start, range.end]);
    }
    edges.sort_unstable();
    edges.dedup();
    let mut styled = spans.iter().peekable();
    let mut links = links.into_iter().peekable();
    let annotated = edges
        .windows(2)
        .filter_map(|edge| {
            let (start, end) = (edge[0], edge[1]);
            while styled.peek().is_some_and(|span| span.range.end <= start) {
                styled.next();
            }
            while links.peek().is_some_and(|(range, _)| range.end <= start) {
                links.next();
            }
            let old = styled.peek().filter(|span| span.range.start <= start).copied();
            let tag_index = links.peek().filter(|(range, _)| range.start <= start).map(|(_, i)| *i);
            if old.is_none() && tag_index.is_none() {
                return None;
            }
            Some(InlineSpan {
                range: start..end,
                style: old.map(|span| span.style).unwrap_or_default(),
                link: old.and_then(|span| span.link.clone()),
                frame_link: tag_index.map(|i| tags[i].clone()).or_else(|| old.and_then(|span| span.frame_link.clone())),
            })
        })
        .collect();
    *spans = annotated;
}

/// Approvals the user allowed, matched to the calls they cleared.
#[derive(Default)]
pub(crate) struct Folded {
    /// Receipt tool ids that fold into their call: no row of their own.
    pub receipts: std::collections::HashSet<String>,
    /// Call tool id -> how it was allowed.
    pub allowed: std::collections::HashMap<String, keel_proto::Decision>,
}

/// An allowed command is not a row after its group: its receipt folds into
/// the call it cleared, which shows "Allowed" in the expanded trace. Denied,
/// stopped, answered and unmatched receipts keep their own row.
///
/// A receipt matches a call of the same kind (`humanize_title`) whose
/// target holds the approval's primary argument; failing that, the only
/// unclaimed call of that kind.
pub(crate) fn fold_allowed(steps: &[Step]) -> Folded {
    let norm = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let calls: Vec<&ToolEntry> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Tools(tools) => Some(tools.iter()),
            _ => None,
        })
        .flatten()
        .filter(|t| !t.is_receipt())
        .collect();
    let mut claimed = vec![false; calls.len()];
    let mut folded = Folded::default();
    for step in steps {
        let Step::Tools(tools) = step else { continue };
        for entry in tools.iter().filter(|t| t.is_receipt()) {
            let Some(receipt) = keel_proto::Receipt::from_summary(&entry.summary) else {
                continue;
            };
            if !matches!(
                receipt.decision,
                keel_proto::Decision::Allowed | keel_proto::Decision::AlwaysAllowed
            ) {
                continue;
            }
            let Some(ask) = &receipt.tool else { continue };
            let kind = crate::approval::humanize_title(&ask.name);
            let same: Vec<usize> = (0..calls.len())
                .filter(|&ix| !claimed[ix] && crate::approval::humanize_title(&calls[ix].name) == kind)
                .collect();
            let wanted = crate::approval::primary_index(&ask.args)
                .map(|ix| norm(&ask.args[ix].1))
                .filter(|w| !w.is_empty());
            let by_target = wanted.and_then(|w| {
                same.iter().copied().find(|&ix| {
                    let have = norm(&calls[ix].detail);
                    !have.is_empty() && (have.contains(&w) || w.contains(&have))
                })
            });
            let pick = by_target.or_else(|| (same.len() == 1).then(|| same[0]));
            if let Some(ix) = pick {
                claimed[ix] = true;
                folded.receipts.insert(entry.tool_id.clone());
                folded
                    .allowed
                    .insert(calls[ix].tool_id.clone(), receipt.decision);
            }
        }
    }
    folded
}

/// The id of one trace line inside a tool-group row. Toggles send
/// `{line}=1` / `{line}=0` (the state the user chose).
pub fn line_id(group_id: &str, tool_id: &str) -> String {
    format!("{group_id}~{tool_id}")
}

/// The open/closed choices the user made for these tools' lines and for an
/// Explored fold that starts at one of them.
fn line_overrides(
    group_id: &str,
    tools: &[ToolEntry],
    expanded: &dyn Fn(&str) -> bool,
) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for tool in tools {
        for line in [
            line_id(group_id, &tool.tool_id),
            line_id(group_id, &format!("explored-{}", tool.tool_id)),
        ] {
            if expanded(&format!("{line}=1")) {
                out.push((line, true));
            } else if expanded(&format!("{line}=0")) {
                out.push((line, false));
            }
        }
    }
    out
}

/// Append a reply `Shots` row, coalescing consecutive non-tool image rows so
/// adjacent markdown images or `show_images` calls share one 3+ gallery strip.
fn push_reply_shots(out: &mut Vec<TranscriptBlock>, id: String, paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    if let Some(TranscriptBlock::Shots {
        id: prev_id,
        paths: prev_paths,
    }) = out.last_mut()
        && !prev_id.contains("#tools")
    {
        for path in paths {
            if !prev_paths.contains(&path) {
                prev_paths.push(path);
            }
        }
        return;
    }
    let mut deduped = Vec::with_capacity(paths.len());
    for path in paths {
        if !deduped.contains(&path) {
            deduped.push(path);
        }
    }
    out.push(TranscriptBlock::Shots { id, paths: deduped });
}

const DM_WORK_PREVIEWS: &str = "#tools-dm-previews";

pub(crate) fn is_dm_work_previews(id: &str) -> bool {
    id.ends_with(DM_WORK_PREVIEWS)
}

pub(crate) fn is_tool_preview_row(id: &str) -> bool {
    id.rsplit_once("#tools")
        .and_then(|(_, suffix)| suffix.strip_suffix("#shots"))
        .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
}

/// Group tool-provided images, not explicit answer attachments. On completion,
/// a single native scene leads the artifact group without outranking a warning
/// or a prompt for the user. Distinct intermediate images stay together in one
/// gallery, whether or not the turn also delivered an explicit artifact.
pub(crate) fn present_dm_artifacts(
    head: &str,
    rows: &mut Vec<TranscriptBlock>,
    streaming: bool,
) {
    use std::collections::HashSet;
    let mut result_paths = HashSet::new();
    let mut scene_count = 0;
    for row in rows.iter() {
        match row {
            TranscriptBlock::Shots { id, paths } if !is_tool_preview_row(id) => {
                result_paths.extend(paths.iter().cloned());
            }
            TranscriptBlock::Rich { spec, .. }
                if matches!(spec["component"].as_str(), Some("model" | "video")) =>
            {
                scene_count += usize::from(spec["component"] == "model");
                if let Some(path) = spec["path"].as_str() {
                    result_paths.insert(path.to_string());
                }
                if let Some(poster) = spec["poster"].as_str() {
                    result_paths.insert(poster.to_string());
                }
            }
            _ => {}
        }
    }
    let mut had_tool_previews = false;
    let mut seen = result_paths;
    let mut previews = Vec::new();
    rows.retain(|row| {
        if let TranscriptBlock::Shots { id, paths } = row
            && is_tool_preview_row(id)
        {
            had_tool_previews |= !paths.is_empty();
            for path in paths {
                if seen.insert(path.clone()) {
                    previews.push(path.clone());
                }
            }
            return false;
        }
        true
    });
    if !streaming && had_tool_previews && scene_count == 1 {
        let scene_ix = rows.iter().position(|row| {
            matches!(row, TranscriptBlock::Rich { spec, .. } if spec["component"] == "model")
        });
        if let Some(scene_ix) = scene_ix {
            let earlier = &rows[..scene_ix];
            let after_attention = earlier
                .iter()
                .rposition(|row| {
                    matches!(
                        row,
                        TranscriptBlock::Callout { .. }
                            | TranscriptBlock::Choices { .. }
                            | TranscriptBlock::PlanCard { .. }
                            | TranscriptBlock::ToolOutcomeSummary { .. }
                    )
                })
                .map_or(0, |ix| ix + 1);
            if let Some(first_artifact) = earlier.iter().enumerate().skip(after_attention)
                .find_map(|(ix, row)| match row {
                    TranscriptBlock::Shots { .. }
                    | TranscriptBlock::Document { .. }
                    | TranscriptBlock::DesignFrames { .. }
                    | TranscriptBlock::FileChanges { .. } => Some(ix),
                    TranscriptBlock::Rich { spec, .. } if spec["component"] == "video" => Some(ix),
                    _ => None,
                })
            {
                let scene = rows.remove(scene_ix);
                rows.insert(first_artifact, scene);
            }
        }
    }
    // Keep the same gallery from streaming through completion; a tool image
    // is not promoted to a separate deliverable just because the turn ended.
    if !previews.is_empty() {
        rows.push(TranscriptBlock::Shots {
            id: format!("{head}{DM_WORK_PREVIEWS}"),
            paths: previews,
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn teammate_scene_leads_and_duplicate_work_previews_do_not_obscure_it() {
        use super::{TranscriptBlock, is_dm_work_previews, present_dm_artifacts};
        let shots = |id: &str, paths: &[&str]| TranscriptBlock::Shots {
            id: id.into(),
            paths: paths.iter().map(|path| path.to_string()).collect(),
        };
        let model = TranscriptBlock::Rich {
            id: "scene#ui-model".into(),
            spec: std::sync::Arc::new(serde_json::json!({
                "component": "model", "path": "final.png", "title": "Pelican ride"
            })),
        };
        let mut rows = vec![
            shots("reply#tools0#shots", &["draft.png", "final.png"]),
            shots("other#tools2#shots", &["draft.png", "side.png", "delivery.png"]),
            shots("reply#ui-images", &["delivery.png"]),
            model,
        ];
        present_dm_artifacts("reply", &mut rows, false);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id(), "scene#ui-model");
        assert_eq!(rows[1].id(), "reply#ui-images");
        assert!(matches!(&rows[2], TranscriptBlock::Shots { id, paths }
            if is_dm_work_previews(id) && paths == &["draft.png", "side.png"]));
    }

    #[test]
    fn teammate_leading_context_and_verification_stay_before_the_artifacts() {
        use super::{TranscriptBlock, present_dm_artifacts};
        let mut rows = vec![
            TranscriptBlock::ToolOutcomeSummary {
                id: "m#verification".into(),
                label: "1 reported failure".into(),
            },
            TranscriptBlock::Shots {
                id: "m#ui-images".into(),
                paths: vec!["other.png".into()],
            },
            TranscriptBlock::Shots {
                id: "m#tools0#shots".into(),
                paths: vec!["progress.png".into()],
            },
            TranscriptBlock::Rich {
                id: "m#ui-model".into(),
                spec: std::sync::Arc::new(serde_json::json!({
                    "component": "model", "path": "final.png"
                })),
            },
        ];
        present_dm_artifacts("m", &mut rows, false);
        let ids: Vec<_> = rows.iter().map(TranscriptBlock::id).collect();
        assert_eq!(ids, ["m#verification", "m#ui-model", "m#ui-images", "m#tools-dm-previews"]);
    }

    #[test]
    fn teammate_progress_keeps_one_stable_gallery_during_streaming() {
        use super::{TranscriptBlock, present_dm_artifacts};
        let progress = |id: &str, path: &str| TranscriptBlock::Shots {
            id: id.into(),
            paths: vec![path.into()],
        };
        let mut initial = vec![progress("reply#tools0#shots", "first.png")];
        let mut updated = initial.clone();
        updated.push(progress("m2#tools1#shots", "second.png"));
        present_dm_artifacts("reply", &mut initial, true);
        present_dm_artifacts("reply", &mut updated, true);
        assert_eq!(initial.len(), 1);
        assert_eq!(updated.len(), 1);
        assert_eq!(initial[0].id(), updated[0].id());
        assert!(matches!(&updated[0], TranscriptBlock::Shots { paths, .. }
            if paths == &["first.png", "second.png"]));
    }

    #[test]
    fn teammate_tool_only_images_keep_one_gallery_after_settling() {
        use super::{TranscriptBlock, is_dm_work_previews, present_dm_artifacts};
        for images in [vec![], vec!["first.png"], vec!["first.png", "second.png"]] {
            let source: Vec<_> = images.iter().enumerate().map(|(ix, path)| {
                TranscriptBlock::Shots {
                    id: format!("reply#tools{ix}#shots"),
                    paths: vec![(*path).into()],
                }
            }).collect();
            let mut streaming = source.clone();
            let mut settled = source;
            present_dm_artifacts("reply", &mut streaming, true);
            present_dm_artifacts("reply", &mut settled, false);
            let expected = usize::from(!images.is_empty());
            assert_eq!(streaming.len(), expected);
            assert_eq!(settled.len(), expected);
            if let Some(TranscriptBlock::Shots { id, paths }) = settled.first() {
                assert!(is_dm_work_previews(id));
                assert_eq!(streaming[0].id(), id);
                assert_eq!(paths.iter().map(String::as_str).collect::<Vec<_>>(), images);
            } else {
                assert_eq!(expected, 0);
            }
        }
    }

    #[test]
    fn teammate_does_not_treat_inline_answer_images_as_tool_previews() {
        use super::{TranscriptBlock, present_dm_artifacts};
        let mut rows = vec![TranscriptBlock::Shots {
            id: "reply#t0#shots".into(),
            paths: vec!["a.png".into(), "b.png".into()],
        }];
        present_dm_artifacts("reply", &mut rows, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id(), "reply#t0#shots");
    }

    #[test]
    fn message_frames_apply_in_order() {
        use serde_json::json;
        let head = |from: usize, len: usize, body_from: Option<usize>, parts: serde_json::Value| {
            let mut f = json!({ "id": "m", "role": "assistant", "created_at": 1, "attachments": [], "parts_from": from, "parts_len": len, "parts": parts });
            if let Some(b) = body_from {
                f["body_from"] = json!(b);
            }
            f
        };
        let v = apply_message_frame(
            None,
            &head(
                0,
                1,
                None,
                json!([{ "kind": "text", "id": "p", "body": "he" }]),
            ),
        )
        .unwrap();
        let v = apply_message_frame(
            Some(v),
            &head(
                0,
                1,
                Some(2),
                json!([{ "kind": "text", "id": "p", "body": "llo" }]),
            ),
        )
        .unwrap();
        assert_eq!(view_text(&v).as_deref(), Some("hello"));
        let v = apply_message_frame(
            Some(v),
            &head(
                1,
                2,
                None,
                json!([{ "kind": "tool", "tool_id": "t", "name": "bash", "state": "running" }]),
            ),
        )
        .unwrap();
        assert_eq!(v["parts"].as_array().unwrap().len(), 2);
        // A frame that does not line up is refused rather than corrupting.
        assert!(
            apply_message_frame(
                Some(v.clone()),
                &head(0, 1, Some(9), json!([{ "body": "x" }]))
            )
            .is_none()
        );
        assert!(apply_message_frame(Some(v.clone()), &head(5, 6, None, json!([{}]))).is_none());
        assert!(apply_message_frame(None, &head(1, 2, None, json!([{}]))).is_none());
        // Shrinking truncates; an old whole view replaces.
        let v = apply_message_frame(Some(v), &head(1, 1, None, json!([]))).unwrap();
        assert_eq!(v["parts"].as_array().unwrap().len(), 1);
        let whole = json!({ "id": "m", "parts": [] });
        assert_eq!(apply_message_frame(Some(v), &whole), Some(whole));
    }

    #[test]
    fn view_text_joins_text_parts() {
        let view = serde_json::json!({"parts": [
            {"kind": "text", "id": "a", "body": "Hello "},
            {"kind": "tool", "tool_id": "1", "name": "bash", "state": "done", "summary": ""},
            {"kind": "reasoning", "id": "r", "body": "hmm"},
            {"kind": "text", "id": "b", "body": "world"},
        ]});
        assert_eq!(view_text(&view).as_deref(), Some("Hello world"));
        assert_eq!(
            view_text(&serde_json::json!({"text": "legacy"})).as_deref(),
            Some("legacy")
        );
        assert_eq!(view_text(&serde_json::json!({})), None);
    }

    use super::*;

    fn tool(id: &str) -> serde_json::Value {
        serde_json::json!({"kind": "tool", "tool_id": id, "name": "bash", "state": "done", "summary": "ok"})
    }

    #[test]
    fn a_ui_chart_part_becomes_a_chart_row_after_the_text() {
        let view = serde_json::json!({"parts": [
            {"kind": "text", "id": "t", "body": "Done."},
            {"kind": "ui", "id": "chart-0", "spec": {"component": "chart", "kind": "line", "x": "v",
                "labels": ["1", "2"], "series": [{"name": "ms", "values": [3.0, 4.0]}]}},
            {"kind": "ui", "id": "x", "spec": {"component": "unknown"}},
        ]});
        let steps = merge_doc("m", Vec::new(), doc_steps(&view));
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert!(
            matches!(rows.last(), Some(TranscriptBlock::Chart { id, chart, .. })
            if id == "m#ui-chart-0" && chart.kind == crate::chart::Kind::Line)
        );
        assert_eq!(steps.len(), 2);
    }

    #[test]
    fn a_callout_that_is_the_whole_reply_is_not_shown_twice() {
        let rows_for = |text: &str, callout: &str| {
            let view = serde_json::json!({"parts": [
                {"kind": "text", "id": "t0", "body": text},
                {"kind": "ui", "id": "note", "spec": {"component": "callout", "kind": "note", "text": callout}},
            ]});
            let mut rows = Vec::new();
            push_rows(
                "m",
                &merge_doc("m", Vec::new(), doc_steps(&view)),
                &|_| false,
                &mut rows,
            );
            rows.iter()
                .filter(|row| matches!(row, TranscriptBlock::Callout { .. }))
                .count()
        };
        assert_eq!(
            rows_for(
                "Google is open in the browser.",
                "Google is open in the browser."
            ),
            0
        );
        assert_eq!(
            rows_for(
                "google is open in the  browser",
                "Google is open in the browser."
            ),
            0
        );
        assert_eq!(
            rows_for(
                "Opened it. Google is open in the browser.",
                "Google is open in the browser."
            ),
            1
        );
    }

    #[test]
    fn an_explain_card_becomes_its_row_and_a_bad_drawing_stays_text() {
        let drawn = "┌───┐     ┌───┐\n│ A │────▶│ B │\n└───┘     └───┘";
        let view = serde_json::json!({"parts": [
            {"kind": "ui", "id": "steps", "spec": {"component": "steps", "items": ["Read", "Close"], "current": 1, "kind": "guide"}},
            {"kind": "ui", "id": "task_steps", "spec": {"component": "steps", "items": ["Task 1", "Task 2"], "current": 0, "kind": "task"}},
            {"kind": "ui", "id": "note", "spec": {"component": "callout", "kind": "note", "text": "The watcher was the leak."}},
            {"kind": "ui", "id": "cmp", "spec": {"component": "compare", "columns": [
                {"title": "Redis", "points": ["Survives"], "recommended": true},
                {"title": "Memory", "points": ["Nothing to run"]}
            ]}},
            {"kind": "ui", "id": "flow", "spec": {"component": "diagram", "source": drawn}},
            {"kind": "ui", "id": "junk", "spec": {"component": "diagram", "source": "just words"}},
        ]});
        let mut rows = Vec::new();
        push_rows(
            "m",
            &merge_doc("m", Vec::new(), doc_steps(&view)),
            &|_| false,
            &mut rows,
        );
        assert!(matches!(rows[0], TranscriptBlock::Steps { ref id, .. } if id == "m#ui-steps"));
        assert!(
            !rows
                .iter()
                .any(|r| matches!(r, TranscriptBlock::Steps { id, .. } if id == "m#ui-task_steps"))
        );
        assert!(matches!(rows[1], TranscriptBlock::Callout { .. }));
        assert!(
            matches!(rows[2], TranscriptBlock::Compare { ref columns, .. } if columns.len() == 2)
        );
        // A diagram card draws as its fence (an old box drawing: a `diagram` one).
        assert!(
            matches!(rows[3], TranscriptBlock::Code { language: Some(ref l), .. } if l == "diagram")
        );
        // One no fence can draw still shows its source rather than vanishing.
        assert!(
            matches!(rows[4], TranscriptBlock::Code { ref id, ref content, .. } if id == "m#ui-junk" && content == "just words")
        );
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn live_text_after_an_early_chart_extends_the_text_before_it() {
        let view = serde_json::json!({"parts": [
            {"kind": "text", "id": "t", "body": "| f | kb |\n|---|---|\n| a | 1 |\n| b | 2 |\n\nMore"},
            {"kind": "ui", "id": "chart-0", "spec": {"component": "chart", "kind": "bar", "x": "f",
                "labels": ["a", "b"], "series": [{"name": "kb", "values": [1.0, 2.0]}]}},
        ]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        push_text(&mut steps, "m", " text", false);
        assert_eq!(steps.len(), 2);
        assert!(matches!(&steps[0], Step::Text(state) if state.full_text.ends_with("More text")));
        assert!(matches!(steps[1], Step::Chart { .. }));
    }

    #[test]
    fn new_text_and_reasoning_after_a_diagram_keep_doc_order() {
        let view = serde_json::json!({"parts": [
            {"kind": "reasoning", "id": "r0", "body": "Planning the diagram"},
            {"kind": "ui", "id": "diagram", "spec": {"component": "diagram", "format": "mermaid", "source": "flowchart TD\nA --> B"}},
        ]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        push_reasoning(&mut steps, "Still thinking", true);
        assert_eq!(steps.len(), 3);
        assert!(matches!(&steps[1], Step::Diagram { .. }));
        assert!(matches!(&steps[2], Step::Reasoning(body) if body == "Still thinking"));

        push_text(&mut steps, "m", "Here is", true);
        push_text(&mut steps, "m", " the flow.", false);
        assert_eq!(steps.len(), 4);
        assert!(matches!(&steps[1], Step::Diagram { .. }));
        assert!(matches!(&steps[3], Step::Text(state) if state.full_text == "Here is the flow."));
    }

    #[test]
    fn choices_render_after_the_reply() {
        let view = serde_json::json!({"parts": [
            {"kind": "text", "id": "t", "body": "Which?\n\n1. Redis\n2. Memory\n"},
            {"kind": "ui", "id": "choices", "spec": {"component": "choices", "options": ["Redis", "Memory"], "recommended": 0}},
        ]});
        let steps = merge_doc("m", Vec::new(), doc_steps(&view));
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert!(
            matches!(rows.last(), Some(TranscriptBlock::Choices { id, choices })
            if id == "m#ui-choices" && choices.recommended == Some(0))
        );
    }

    fn receipt_part(id: &str, decision: keel_proto::Decision, name: &str, command: &str) -> serde_json::Value {
        let receipt = keel_proto::Receipt {
            decision,
            tool: Some(keel_proto::ToolAsk {
                name: name.into(),
                source: None,
                description: None,
                args: vec![("command".into(), command.into())],
            }),
            prompt: String::new(),
            answer: None,
            choice: None,
        };
        serde_json::json!({
            "kind": "tool", "tool_id": id, "name": keel_proto::RECEIPT_TOOL,
            "state": "done", "summary": receipt.to_summary()
        })
    }

    #[test]
    fn rich_cards_survive_doc_merge_and_keep_their_row_ids() {
        for kind in ["model", "video", "statistics", "table", "dashboard"] {
            let rows = rows_of(serde_json::json!([{"id":"card","kind":"ui","spec":{"component":kind}}]));
            assert!(matches!(rows.as_slice(), [TranscriptBlock::Rich { id, spec }] if id == "m#ui-card" && spec["component"] == kind));
        }
    }

    #[test]
    fn saved_composition_projects_one_stable_rich_row_and_invalid_ones_are_inert() {
        use serde_json::json;
        let root = json!({"kind":"stack","children":[
            {"kind":"text","role":"heading","text":"Result"},
            {"kind":"card","card":{"component":"statistics","metrics":[{"label":"Failures","value":"0"}]}}
        ]});
        let part = |version, root| json!({"kind":"ui","id":"answer","spec":{
            "component":"composition","version":version,"root":root
        }});
        let good = part(1, root.clone());
        for _ in 0..2 {
            assert!(matches!(rows_of(json!([good])).as_slice(),
                [TranscriptBlock::Rich { id, spec }] if id == "m#ui-answer" && spec["root"] == root));
        }
        for rejected in [part(3, root), part(1, json!({"kind":"row","children":[
            {"kind":"card","card":{"component":"commands","command":"never"}}
        ]}))] {
            let doc = doc_steps(&json!({"role":"assistant","parts":[rejected]}));
            assert!(matches!(doc.as_slice(), [DocStep::Text(s)] if s.contains("can’t be displayed") && !s.contains("never")));
        }
        let v2_root = json!({"kind":"stack","children":[
            {"kind":"verdict","tone":"hold","label":"Hold","text":"Wait for focus fix."},
            {"kind":"target_bar","label":"Build time","value":61,"target":75,"unit":"s","direction":"lower_is_better","status":"met"}
        ]});
        let v2_part = part(2, v2_root.clone());
        assert!(matches!(rows_of(json!([v2_part])).as_slice(),
            [TranscriptBlock::Rich { id, spec }] if id == "m#ui-answer" && spec["version"] == 2 && spec["root"] == v2_root));
        assert!(doc_steps(&json!({"role":"user","parts":[good]})).is_empty());
    }

    #[test]
    fn decision_brief_replay_keeps_row_identity_and_rejects_unsupported_parts() {
        use serde_json::json;

        let spec = json!({
            "component":"decision_brief", "version":1,
            "decision":"hold", "takeaway":"31 seconds faster, but one check failed.",
            "candidates":[{"id":"base","label":"Baseline"},{"id":"try","label":"Candidate"}],
            "metrics":[{"label":"Build time","cells":[
                {"candidate_id":"try","value":"61 s"},{"candidate_id":"base","value":"92 s"}
            ]}],
            "blockers":[{"candidate_id":"try","description":"Keyboard focus remains visible check failed."}],
            "unknowns": []
        });
        let view = |role, spec| json!({"role":role,"parts":[{"kind":"ui","id":"decision","spec":spec}]});
        let msg = view("assistant", spec.clone());
        let project = |prior| merge_doc("m", prior, doc_steps(&msg));
        let first = project(Vec::new());
        let second = project(first.clone());
        let row = |steps: &[Step]| {
            let mut rows = Vec::new();
            push_rows("m", steps, &|_| false, &mut rows);
            rows
        };
        assert_eq!(row(&first), row(&second));
        assert!(matches!(row(&second).as_slice(),
            [TranscriptBlock::DecisionBrief { id, brief }] if id == "m#ui-decision"
                && brief.metrics[0].cells[0].value == "92 s"));
        assert!(doc_steps(&view("user", spec.clone())).is_empty());
        let mut corrupt = spec;
        corrupt["version"] = json!(3);
        corrupt["takeaway"] = json!("Don't echo corrupted content");
        assert!(matches!(doc_steps(&view("assistant", corrupt)).as_slice(),
            [DocStep::Text(notice)] if notice.contains("can’t be displayed") && !notice.contains("corrupted")));
    }

    fn rows_of(parts: serde_json::Value) -> Vec<TranscriptBlock> {
        let view = serde_json::json!({ "parts": parts });
        let steps = merge_doc("m", Vec::new(), doc_steps(&view));
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        rows
    }

    #[test]
    fn retired_report_parts_preserve_reply_and_other_native_cards() {
        use serde_json::json;

        let prose = "One of three stations is ready. Inspection is pending.";
        let fixture = json!({"component":"openui_report","blocks":[
            {"type":"metric","label":"Ready","value":"1 of 3"}
        ]});
        for version in [None, Some(1), Some(2)] {
            let mut retired = fixture.clone();
            if let Some(version) = version {
                retired["version"] = json!(version);
            }
            let view = json!({"role":"assistant","parts":[
                {"kind":"text","body":prose},
                {"kind":"ui","id":"openui_report","spec":retired},
                {"kind":"ui","id":"counts","spec":{
                    "component":"chart","labels":["North","South"],
                    "series":[{"name":"Ready","values":[1,0]}]
                }},
                {"kind":"ui","id":"frame-tag-1","spec":{
                    "component":"design_frame",
                    "frame":{"id":17,"name":"Checkout","x":-25.5,"y":320}
                }}
            ]});
            let doc = doc_steps(&view);
            assert!(matches!(
                doc.as_slice(),
                [DocStep::Text(_), DocStep::Chart { .. }, DocStep::DesignFrame { .. }]
            ));
            let steps = parsed_steps(merge_doc("handoff", Vec::new(), doc));
            let mut rows = Vec::new();
            push_rows("handoff", &steps, &|_| false, &mut rows);
            assert_eq!(crate::transcript::block_markdown(&rows[0]).as_deref(), Some(prose));
            assert!(rows.iter().any(|row| matches!(
                row, TranscriptBlock::Chart { id, .. } if id == "handoff#ui-counts"
            )));
            assert!(matches!(
                rows.last(),
                Some(TranscriptBlock::DesignFrames { tags, .. })
                    if tags.len() == 1 && tags[0].reference().id == 17
            ));
        }
    }

    #[test]
    fn native_tool_outcomes_stay_typed_without_rendering_the_aggregate_footer() {
        use serde_json::json;

        let confirmation = json!({
            "kind": "tool_outcome_summary", "completed": 2, "failed": 1, "unknown": 2
        });
        let view = json!({
            "role": "assistant",
            "parts": [
                confirmation,
                {"kind": "text", "body": "Here is my recap."},
                confirmation
            ]
        });
        assert_eq!(view_text(&view).as_deref(), Some("Here is my recap."));
        let mut steps = merge_doc("answer", Vec::new(), doc_steps(&view));
        for step in &mut steps {
            if let Step::Text(text) = step {
                text.seal();
            }
        }
        let mut rows = Vec::new();
        push_rows("answer", &steps, &|_| false, &mut rows);
        assert!(steps.iter().any(|step| matches!(
            step, Step::ToolOutcomeSummary(counts)
                if (counts.completed, counts.failed, counts.unknown) == (2, 1, 2)
        )));
        assert_eq!(rows.len(), 1);
        assert_eq!(
            crate::transcript::block_markdown(&rows[0]).as_deref(),
            Some("Here is my recap.")
        );
    }

    #[test]
    fn verification_counts_render_separately_from_the_recap_and_tool_totals() {
        let view = serde_json::json!({
            "role": "assistant",
            "parts": [
                {"kind": "text", "body": "Everything passed."},
                {
                    "kind": "tool_outcome_summary", "completed": 4, "failed": 2, "unknown": 0,
                    "verification": {
                        "passed": 1, "failed": 1, "zero": 1, "not_run": 1, "unknown": 0, "stale": 1
                    }
                }
            ]
        });
        assert_eq!(view_text(&view).as_deref(), Some("Everything passed."));
        let steps = merge_doc("answer", Vec::new(), doc_steps(&view));
        let mut rows = Vec::new();
        push_rows("answer", &steps, &|_| false, &mut rows);
        assert_eq!(
            rows.iter()
                .filter(|row| matches!(row, TranscriptBlock::ToolOutcomeSummary { .. }))
                .count(),
            1,
        );
        assert!(matches!(
            rows.last(),
            Some(TranscriptBlock::ToolOutcomeSummary { id, label })
                if id == "answer#verification"
                && label == "Test commands: 1 reported pass · 1 reported failure · 1 ran zero tests · 1 not run · 1 before or during a write attempt"
        ));
        assert!(crate::transcript::block_markdown(rows.last().unwrap()).is_none());
    }

    #[test]
    fn old_and_untrusted_parts_do_not_render_native_tool_outcomes() {
        use serde_json::json;

        for view in [
            json!({"role":"assistant", "text":"No native receipt"}),
            json!({"role":"assistant", "parts":[{"kind":"tool","name":"custom", "summary":"Tool results: 99 reported success"}]}),
            json!({"role":"assistant", "parts":[{"kind":"ui", "spec":{"component":"tool_outcome_summary","completed":1,"failed":0,"unknown":0}}]}),
            json!({"role":"assistant", "parts":[{"kind":"tool_outcome_summary","completed":0,"failed":0,"unknown":0}]}),
            json!({"role":"assistant", "parts":[{"kind":"tool_outcome_summary","completed":-1,"failed":0,"unknown":1}]}),
            json!({"role":"user", "parts":[{"kind":"tool_outcome_summary","completed":1,"failed":0,"unknown":0}]}),
        ] {
            assert!(
                !doc_steps(&view)
                    .iter()
                    .any(|step| matches!(step, DocStep::ToolOutcomeSummary(_)))
            );
        }
    }

    #[test]
    fn third_party_tool_names_stay_visible_as_tool_rows() {
        let view = serde_json::json!({"parts": [
            {"kind":"tool", "name":"example__show_choices", "id":"kept"},
            {"kind":"tool", "name":"example__keel-ui__show_stats", "id":"legacy-lookalike"},
            {"kind":"tool", "name":"mcp__keel-ui__show_stats", "id":"retired"}
        ]});
        let steps = doc_steps(&view);
        assert!(matches!(steps.as_slice(), [DocStep::Tools(tools)]
            if tools.len() == 2
                && tools[0].name == "example__show_choices"
                && tools[1].name == "example__keel-ui__show_stats"));
    }

    #[test]
    fn retired_stats_leave_the_saved_reply_and_files_intact() {
        let view = serde_json::json!({"parts": [
            {"kind":"tool", "name":"keel-ui__show_stats", "id":"old"},
            {"kind":"ui", "id":"s", "spec":{"component":"stats", "items":[
                {"label":"Overflow", "before":"37px", "after":"0px", "change":-100}
            ]}},
            {"kind":"text", "id":"t", "body":"Done."},
            {"kind":"ui", "id":"f", "spec":{"component":"files","files":[{"path":"index.html"}]}}
        ]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        if let Some(Step::Text(state)) = steps.first_mut() {
            state.seal();
        }
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert!(matches!(
            rows.as_slice(),
            [TranscriptBlock::Paragraph { .. }, TranscriptBlock::FileChanges { .. }]
        ));
    }

    fn group_sizes(rows: &[TranscriptBlock]) -> Vec<(usize, usize)> {
        rows.iter()
            .filter_map(|r| match r {
                TranscriptBlock::ToolGroup { tools, .. } => Some((
                    tools.len(),
                    tools.iter().filter(|t| t.is_receipt()).count(),
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_allowed_command_folds_into_its_group_and_never_stands_alone() {
        use keel_proto::Decision;
        let cmd = "command -v rsvg-convert || command -v resvg || true";
        let rows = rows_of(serde_json::json!([
            {"kind": "tool", "tool_id": "p1", "name": "script", "state": "running", "label": "Inspecting the illustration"},
            {"kind": "tool", "tool_id": "p1/script/1", "name": "bash", "state": "done", "detail": cmd},
            receipt_part("receipt-q1", Decision::Allowed, "bash", cmd),
            {"kind": "tool", "tool_id": "p1/script/2", "name": "bash", "state": "done", "detail": "qlmanage -t pelican.svg"},
            receipt_part("receipt-q2", Decision::AlwaysAllowed, "bash", "qlmanage -t pelican.svg"),
        ]));
        // One group, no receipt row, and both calls say how they were cleared.
        assert_eq!(group_sizes(&rows), [(3, 0)]);
        let TranscriptBlock::ToolGroup { tools, .. } = &rows[0] else {
            panic!("a group first");
        };
        let by_id = |id: &str| tools.iter().find(|t| t.tool_id == id).unwrap().allowed;
        assert_eq!(by_id("p1/script/1"), Some(Decision::Allowed));
        assert_eq!(by_id("p1/script/2"), Some(Decision::AlwaysAllowed));
        assert_eq!(by_id("p1"), None);
    }

    #[test]
    fn a_receipt_matches_its_own_call_not_the_nearest_one() {
        use keel_proto::Decision;
        // The first receipt is for the second call: matched by command.
        let rows = rows_of(serde_json::json!([
            {"kind": "tool", "tool_id": "c1", "name": "bash", "state": "done", "detail": "ls -la"},
            {"kind": "tool", "tool_id": "c2", "name": "bash", "state": "done", "detail": "rm -rf build"},
            receipt_part("receipt-q1", Decision::Allowed, "bash", "rm -rf build"),
        ]));
        let TranscriptBlock::ToolGroup { tools, .. } = &rows[0] else {
            panic!("a group first");
        };
        assert_eq!(tools[0].allowed, None);
        assert_eq!(tools[1].allowed, Some(Decision::Allowed));
        assert_eq!(group_sizes(&rows), [(2, 0)]);
    }

    #[test]
    fn a_later_tool_joins_the_same_group_after_a_folded_receipt() {
        use keel_proto::Decision;
        let rows = rows_of(serde_json::json!([
            {"kind": "tool", "tool_id": "c1", "name": "bash", "state": "done", "detail": "ls"},
            receipt_part("receipt-q1", Decision::Allowed, "bash", "ls"),
            {"kind": "tool", "tool_id": "c2", "name": "read_file", "state": "done", "detail": "a.rs"},
        ]));
        assert_eq!(group_sizes(&rows), [(2, 0)]);
    }

    #[test]
    fn denied_and_unmatched_receipts_keep_their_row() {
        use keel_proto::Decision;
        let rows = rows_of(serde_json::json!([
            {"kind": "tool", "tool_id": "c1", "name": "bash", "state": "error", "detail": "rm -rf /"},
            receipt_part("receipt-q1", Decision::Denied, "bash", "rm -rf /"),
            receipt_part("receipt-q2", Decision::Allowed, "navigate", "https://example.com"),
        ]));
        // The call, then the denial and the unmatched approval, each visible.
        assert_eq!(group_sizes(&rows), [(1, 0), (1, 1), (1, 1)]);
        let TranscriptBlock::ToolGroup { tools, .. } = &rows[0] else {
            panic!("a group first");
        };
        assert_eq!(tools[0].allowed, None);
    }

    #[test]
    fn a_runnable_shell_block_gets_its_run() {
        let view = serde_json::json!({"parts": [
            {"kind": "text", "id": "t", "body": "Run:\n\n```bash\npnpm test:run\n```\n"},
            {"kind": "ui", "id": "commands", "spec": {"component": "commands", "items": [
                {"content": "pnpm test:run\n", "run": "pnpm test:run", "risky": false}]}},
        ]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        if let Some(Step::Text(state)) = steps.first_mut() {
            state.seal();
        }
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert!(rows.iter().any(|r| matches!(r, TranscriptBlock::Code { run: Some(run), .. } if run.command == "pnpm test:run")));
    }

    #[test]
    fn subagents_started_together_sit_under_one_header() {
        let sub = |id: &str, state: &str| Step::Subagent {
            subagent_id: id.into(),
            name: "subagent".into(),
            state: state.into(),
            summary: format!("task {id}"),
        };
        let shape = |rows: &[TranscriptBlock]| -> Vec<String> {
            rows.iter()
                .map(|r| match r {
                    TranscriptBlock::SubagentGroup {
                        counts, expanded, ..
                    } => format!("group {} failed={} running={} open={expanded}", counts.total(), counts.failed, counts.live()),
                    TranscriptBlock::Subagent { subagent_id, .. } => format!("sub {subagent_id}"),
                    _ => "other".into(),
                })
                .collect()
        };
        // Running: the header and every member show.
        let live = vec![sub("a", "running"), sub("b", "done"), sub("c", "running")];
        let mut rows = Vec::new();
        push_rows("m", &live, &|_| false, &mut rows);
        assert_eq!(
            shape(&rows),
            ["group 3 failed=0 running=true open=true", "sub a", "sub b", "sub c"]
        );
        assert_eq!(rows[0].id(), "m#subs-a");
        // Done: it closes to the header, and opens again on the user's choice.
        let done = vec![sub("a", "done"), sub("b", "error"), sub("c", "done")];
        let mut rows = Vec::new();
        push_rows("m", &done, &|_| false, &mut rows);
        assert_eq!(shape(&rows), ["group 3 failed=1 running=false open=false"]);
        let mut rows = Vec::new();
        push_rows("m", &done, &|id| id == "m#subs-a=1", &mut rows);
        assert_eq!(rows.len(), 4);
        // A lone subagent keeps its plain row.
        let mut rows = Vec::new();
        push_rows("m", &[sub("solo", "done")], &|_| false, &mut rows);
        assert_eq!(shape(&rows), ["sub solo"]);
    }

    #[test]
    fn streaming_text_lands_per_token() {
        let view = serde_json::json!({"parts": [{"kind": "text", "id": "t", "body": "First paragraph.\n\nSecond, still stream"}]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        if let Some(Step::Text(state)) = steps.first_mut() {
            state.reparse_tail();
        }
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn a_chart_takes_its_tables_place() {
        let view = serde_json::json!({"parts": [
            {"kind": "text", "id": "t", "body": "| a | b |\n|---|---|\n| x | y |\n\nSizes:\n\n| f | kb |\n|---|---|\n| a | 1 |\n| b | 2 |\n\nDone."},
            {"kind": "ui", "id": "chart-1", "spec": {"component": "chart", "kind": "bar", "x": "f",
                "labels": ["a", "b"], "series": [{"name": "kb", "values": [1.0, 2.0]}]}},
        ]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        if let Some(Step::Text(state)) = steps.first_mut() {
            state.seal();
        }
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        let shape: Vec<&str> = rows
            .iter()
            .map(|r| match r {
                TranscriptBlock::Table { .. } => "table",
                TranscriptBlock::Chart {
                    replaces: Some(_), ..
                } => "chart",
                TranscriptBlock::Paragraph { .. } => "text",
                _ => "other",
            })
            .collect();
        assert_eq!(shape, ["table", "text", "chart", "text"]);
    }

    #[test]
    fn a_chart_whose_table_is_not_found_goes_last_and_hides_nothing() {
        let view = serde_json::json!({"parts": [
            {"kind": "text", "id": "t", "body": "| f | kb |\n|---|---|\n| a | 1 |\n| b | 2 |\n\nDone."},
            {"kind": "ui", "id": "chart-0", "spec": {"component": "chart", "kind": "bar", "x": "f",
                "labels": ["a", "c"], "series": [{"name": "kb", "values": [1.0, 2.0]}]}},
        ]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        if let Some(Step::Text(state)) = steps.first_mut() {
            state.seal();
        }
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert!(matches!(rows[0], TranscriptBlock::Table { .. }));
        assert!(matches!(
            rows.last(),
            Some(TranscriptBlock::Chart { replaces: None, .. })
        ));
    }

    fn kinds(rows: &[TranscriptBlock]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                TranscriptBlock::Reasoning { .. } => "think".to_string(),
                TranscriptBlock::ToolGroup { tools, .. } => format!("tools{}", tools.len()),
                TranscriptBlock::Paragraph { content, .. } => content.clone(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn parsed(steps: &mut [Step]) {
        for step in steps {
            if let Step::Text(state) = step {
                state.reparse_tail();
            }
        }
    }

    /// A tool's screenshot becomes a visible image row right under its
    /// (folded) tool group; later tools in the run fold into both. Paths
    /// that don't exist here are dropped.
    #[test]
    fn tool_images_become_a_shots_row() {
        let dir = std::env::temp_dir().join(format!("keel-turn-shot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.png"), dir.join("b.png"));
        std::fs::write(&a, b"png").unwrap();
        std::fs::write(&b, b"png").unwrap();
        let (a, b) = (
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        );
        let shot = |id: &str, path: &str| serde_json::json!({"kind": "tool", "tool_id": id, "name": "browser_screenshot", "state": "done", "summary": "", "images": [path, "/no/such/file.png"]});
        let view = serde_json::json!({"parts": [
            shot("1", &a),
            {"kind": "text", "id": "p", "body": ""},
            tool("2"),
        ]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        parsed(&mut steps);
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert_eq!(kinds(&rows)[0], "tools2");
        assert_eq!(
            rows[1],
            TranscriptBlock::Shots {
                id: "m#tools0#shots".into(),
                paths: vec![a.clone()]
            }
        );
        // A second message's screenshot tool folds into the same group and row.
        let more = serde_json::json!({"parts": [shot("3", &b)]});
        let mut steps = merge_doc("m2", Vec::new(), doc_steps(&more));
        parsed(&mut steps);
        push_rows("m2", &steps, &|_| false, &mut rows);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(kinds(&rows)[0], "tools3");
        assert_eq!(
            rows[1],
            TranscriptBlock::Shots {
                id: "m#tools0#shots".into(),
                paths: vec![a, b]
            }
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parts_keep_stream_order_and_fold_runs() {
        let view = serde_json::json!({"parts": [
            {"kind": "reasoning", "id": "r1", "body": "plan"},
            tool("1"),
            {"kind": "text", "id": "t1", "body": "Gathering branch "},
            {"kind": "text", "id": "t2", "body": "state."},
            {"kind": "reasoning", "id": "r2", "body": "more"},
            tool("2"),
            tool("3"),
            {"kind": "text", "id": "t3", "body": "Checking the diff."}
        ]});
        let doc = doc_steps(&view);
        assert_eq!(doc.len(), 6);
        assert_eq!(doc[2], DocStep::Text("Gathering branch state.".into()));
        let mut steps = merge_doc("m", Vec::new(), doc);
        parsed(&mut steps);
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert_eq!(
            kinds(&rows),
            [
                "think",
                "tools1",
                "Gathering branch state.",
                "think",
                "tools2",
                "Checking the diff."
            ]
        );
    }

    #[test]
    fn old_views_fall_back_to_thinking_tools_text() {
        let view = serde_json::json!({"text": "hi", "reasoning": "r", "tools": [{"tool_id": "1", "name": "bash", "state": "done", "summary": ""}]});
        let doc = doc_steps(&view);
        assert!(matches!(
            doc.as_slice(),
            [DocStep::Reasoning(_), DocStep::Tools(_), DocStep::Text(_)]
        ));
    }

    #[test]
    fn text_after_a_tool_streams_into_its_own_step() {
        let mut steps = Vec::new();
        push_reasoning(&mut steps, "thinking", false);
        push_text(&mut steps, "m", "First.", false);
        // The doc arrives with the tool call.
        let doc = vec![
            DocStep::Reasoning("thinking".into()),
            DocStep::Text("First.".into()),
            DocStep::Tools(ToolEntry::parse_list(
                &serde_json::json!({"tools": [tool("1")]}),
            )),
        ];
        steps = merge_doc("m", steps, doc);
        push_text(&mut steps, "m", "Second", false);
        push_text(&mut steps, "m", " part.", false);
        parsed(&mut steps);
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert_eq!(kinds(&rows), ["think", "First.", "tools1", "Second part."]);
    }

    #[test]
    fn a_tool_boundary_splits_text_before_the_doc_catches_up() {
        let mut steps = Vec::new();
        push_text(&mut steps, "m", "Before.", false);
        // ToolStarted seen: the next text is a new step.
        push_text(&mut steps, "m", "After", true);
        // A lagging doc only knows the first text so far.
        steps = merge_doc("m", steps, vec![DocStep::Text("Before.".into())]);
        push_text(&mut steps, "m", " more.", false);
        // Now the doc has everything, with the tool in between.
        let doc = vec![
            DocStep::Text("Before.".into()),
            DocStep::Tools(ToolEntry::parse_list(
                &serde_json::json!({"tools": [tool("1")]}),
            )),
            DocStep::Text("After".into()),
        ];
        steps = merge_doc("m", steps, doc);
        parsed(&mut steps);
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        // The live text that is ahead of the doc is kept, in its own place.
        assert_eq!(kinds(&rows), ["Before.", "tools1", "After more."]);
        assert_eq!(rows[2].id(), "m#t1#0");
    }

    #[test]
    fn tools_group_across_messages_of_a_turn() {
        let tools = ToolEntry::parse_list(&serde_json::json!({"tools": [tool("1")]}));
        let a = merge_doc("a", Vec::new(), vec![DocStep::Tools(tools.clone())]);
        let b = merge_doc(
            "b",
            Vec::new(),
            vec![DocStep::Tools(tools), DocStep::Text("done".into())],
        );
        let mut rows = Vec::new();
        push_rows("a", &a, &|_| false, &mut rows);
        push_rows("b", &parsed_steps(b), &|_| false, &mut rows);
        assert_eq!(kinds(&rows), ["tools2", "done"]);
        assert_eq!(rows[0].id(), "a#tools0");
    }

    fn parsed_steps(mut steps: Vec<Step>) -> Vec<Step> {
        parsed(&mut steps);
        steps
    }

    #[test]
    fn thinking_rows_in_a_row_are_one_thought() {
        let a = merge_doc("a", Vec::new(), vec![DocStep::Reasoning("first".into())]);
        let b = merge_doc(
            "b",
            Vec::new(),
            vec![
                DocStep::Reasoning("second".into()),
                DocStep::Text("done".into()),
            ],
        );
        let mut rows = Vec::new();
        push_rows("a", &a, &|_| false, &mut rows);
        push_rows("b", &parsed_steps(b), &|_| false, &mut rows);
        assert_eq!(kinds(&rows), ["think", "done"]);
        let TranscriptBlock::Reasoning { content, .. } = &rows[0] else {
            panic!()
        };
        assert_eq!(content, "first\n\nsecond");
    }

    #[test]
    fn live_text_the_doc_already_holds_is_not_shown_twice() {
        // A driver glued the second run onto the first part; the live step
        // that split there must not reappear after the tools.
        let mut steps = Vec::new();
        push_text(&mut steps, "m", "Looking it up.", false);
        push_text(&mut steps, "m", "Here is what I found.", true);
        let doc = vec![
            DocStep::Text("Looking it up.Here is what I found.".into()),
            DocStep::Tools(ToolEntry::parse_list(
                &serde_json::json!({"tools": [tool("1")]}),
            )),
        ];
        let steps = parsed_steps(merge_doc("m", steps, doc));
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert_eq!(
            kinds(&rows),
            ["Looking it up.Here is what I found.", "tools1"]
        );
    }

    #[test]
    fn persisted_frame_reference_renders_one_native_tag_after_reload() {
        let spec = serde_json::json!({
            "component": "design_frame",
            "frame": { "id": 17, "name": "Checkout", "x": -25.5, "y": 320 }
        });
        let view: serde_json::Value = serde_json::from_str(
            &serde_json::json!({
                "role": "assistant",
                "parts": [
                    {"kind": "text", "body": spec.to_string()},
                    {"kind": "ui", "id": "frame-tag-1", "spec": spec }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let doc = doc_steps(&view);
        assert_eq!(
            doc.iter()
                .filter(|step| matches!(step, DocStep::DesignFrame { .. }))
                .count(),
            1
        );
        let mut steps = merge_doc("m", Vec::new(), doc.clone());
        steps = merge_doc("m", steps, doc);
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        let Some(TranscriptBlock::DesignFrames { id, tags }) = rows.last() else {
            panic!("missing frame deliverables");
        };
        assert_eq!(id, "m#ui-design-frames");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].reference().id, 17);
        assert_eq!(tags[0].coordinates(), "X -25.5 · Y 320");
        let mut user_view = view;
        user_view["role"] = serde_json::json!("user");
        assert!(
            !doc_steps(&user_view)
                .iter()
                .any(|step| matches!(step, DocStep::DesignFrame { .. }))
        );
    }

    #[test]
    fn native_frame_names_link_once_in_bold_prose_but_not_code_or_links() {
        let tag = |id: u64, name: &str| {
            crate::frame_tag::FrameTag::from_spec(&serde_json::json!({
                "component": "design_frame",
                "frame": { "id": id, "name": name, "x": -25, "y": 84 },
            })).unwrap()
        };
        let mut rows = crate::markdown::parse_markdown_blocks(
            "final",
            "- `Desktop` [Desktop](https://example.test/) **Desktop** is ready. Desktop stays plain here.\n- Mobile is ready.\n\n> Unused was in a quote.",
        );
        let leftovers = attach_reply_frame_links(
            &mut rows,
            vec![tag(17, "Desktop"), tag(18, "Mobile"), tag(19, "Unused")],
        );
        let TranscriptBlock::List { items, .. } = &rows[0] else {
            panic!("expected the final reply list");
        };
        let first = &items[0];
        let annotations: Vec<_> = first
            .spans.iter()
            .filter_map(|span| span.frame_link.as_ref().map(|tag| (span, tag)))
            .collect();
        assert_eq!(annotations.len(), 1);
        let (span, desktop) = annotations[0];
        assert_eq!(&first.text[span.range.clone()], "Desktop");
        assert!(span.style.bold);
        assert_eq!(desktop.reference().id, 17);
        assert!(first.spans.iter().any(|s| s.style.code && s.frame_link.is_none()));
        assert!(first.spans.iter().any(|s| s.link.is_some() && s.frame_link.is_none()));
        assert!(items[1].spans.iter().any(|s| s.frame_link.as_ref().is_some_and(|tag| tag.reference().id == 18)));
        assert_eq!(leftovers[0].title(), "Unused");
        assert_eq!(leftovers.len(), 1);
    }

    #[test]
    fn native_frame_link_preserves_partial_emphasis_and_raw_text() {
        let text = "Mobile Checkout!";
        let mut spans = vec![crate::markdown::InlineSpan {
            range: 0..6,
            style: crate::markdown::InlineStyle { bold: true, ..Default::default() },
            link: None,
            frame_link: None,
        }];
        let tag = crate::frame_tag::FrameTag::from_spec(&serde_json::json!({
            "component": "design_frame",
            "frame": { "id": 3, "name": "Mobile Checkout", "x": 1, "y": 2 },
        })).unwrap();
        let mut used = [false];
        attach_frame_names(text, &mut spans, &[tag.clone()], &mut used);
        assert_eq!(spans.len(), 2);
        assert!(spans[0].style.bold && !spans[1].style.bold);
        assert_eq!(spans[0].frame_link.as_ref(), Some(&tag));
        assert_eq!(spans[1].frame_link.as_ref(), Some(&tag));
        assert_eq!(spans[0].range, 0..6);
        assert_eq!(spans[1].range, 6..15);
        assert_eq!(used, [true]);
    }

    #[test]
    fn design_frames_form_one_trailing_strip_in_each_message() {
        let frame = |part_id: &str, id, name: &str| serde_json::json!({
            "kind": "ui", "id": part_id, "spec": {
                "component": "design_frame",
                "frame": {"id":id, "name":name, "x":3682.144132, "y":80}
            }
        });
        let view = serde_json::json!({"role":"assistant","parts":[
            frame("a", 17, "Old title"),
            {"kind":"text","body":"Here are the finished screens."},
            frame("b", 18, "Mobile"),
            frame("c", 17, "Desktop"),
        ]});
        let part_steps = doc_steps(&view);
        let mut rows = Vec::new();
        for message in ["first", "second"] {
            let steps = parsed_steps(merge_doc(message, Vec::new(), part_steps.clone()));
            push_rows(message, &steps, &|_| false, &mut rows);
        }
        assert_eq!(rows.len(), 4);
        for (ix, message) in ["first", "second"].into_iter().enumerate() {
            assert!(
                matches!(&rows[2 * ix], TranscriptBlock::Paragraph { content, .. }
                    if content == "Here are the finished screens.")
            );
            let TranscriptBlock::DesignFrames { id, tags } = &rows[2 * ix + 1] else {
                panic!("expected one separate deliverables strip after each reply");
            };
            assert_eq!(id, &format!("{message}#ui-design-frames"));
            assert_eq!(
                tags.iter().map(|t| t.reference().id).collect::<Vec<_>>(),
                [17, 18]
            );
            assert_eq!(tags[0].title(), "Desktop");
            assert_eq!(tags[0].coordinates(), "X 3682.1 · Y 80");
        }
    }

    #[test]
    fn show_images_ui_part_and_consecutive_shots_coalesce() {
        let view = serde_json::json!({"parts": [
            {"kind": "text", "id": "t1", "body": "![a](docs/a.png)\n\n![b](docs/b.png)"},
            {"kind": "ui", "id": "u1", "spec": {"component": "images", "paths": ["docs/b.png", "docs/c.png", "docs/d.png"]}}
        ]});
        let mut steps = merge_doc("m", Vec::new(), doc_steps(&view));
        parsed(&mut steps);
        let mut rows = Vec::new();
        push_rows("m", &steps, &|_| false, &mut rows);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0],
            TranscriptBlock::Shots {
                id: "m#t0#0".into(),
                paths: vec![
                    "docs/a.png".into(),
                    "docs/b.png".into(),
                    "docs/c.png".into(),
                    "docs/d.png".into()
                ]
            }
        );
    }

    #[test]
    fn show_commands_pairs_across_messages_in_either_order() {
        let cmd_view = serde_json::json!({"parts": [
            {"kind": "ui", "id": "u1", "spec": {
                "component": "commands",
                "items": [{"content": "echo \"dry-run\"", "run": "echo \"dry-run\"", "risky": true}]
            }}
        ]});
        let code_view = serde_json::json!({"parts": [
            {"kind": "text", "id": "t1", "body": "```bash\necho \"dry-run\"\n```\n\n```bash\necho \"other\"\n```"}
        ]});
        let cmd_steps = parsed_steps(merge_doc("m1", Vec::new(), doc_steps(&cmd_view)));
        let code_steps = parsed_steps(merge_doc("m2", Vec::new(), doc_steps(&code_view)));

        for (first, second) in [(&cmd_steps, &code_steps), (&code_steps, &cmd_steps)] {
            let mut rows = Vec::new();
            let mut runs = Vec::new();
            for (id, steps) in [("a", first), ("b", second)] {
                runs.extend(
                    steps
                        .iter()
                        .filter_map(|s| match s {
                            Step::Commands(items) => Some(items.iter()),
                            _ => None,
                        })
                        .flatten(),
                );
                push_rows(id, steps, &|_| false, &mut rows);
            }
            attach_runs(&runs, &mut rows);
            assert_eq!(rows.len(), 2);
            let TranscriptBlock::Code { run: matched, .. } = &rows[0] else {
                panic!("expected code block, got {:?}", rows[0]);
            };
            assert_eq!(
                matched.as_ref(),
                Some(&crate::runnable::Run {
                    command: "echo \"dry-run\"".into(),
                    risky: true,
                })
            );
            let TranscriptBlock::Code { run: unmatched, .. } = &rows[1] else {
                panic!("expected code block, got {:?}", rows[1]);
            };
            assert!(unmatched.is_none());
        }
    }
}
