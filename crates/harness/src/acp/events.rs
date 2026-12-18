//! Translates only display events and explicit, one-time permission choices.
use std::collections::{HashMap, HashSet};

use keel_proto::{
    AgentEvent, OptionRole, QuestionKind, QuestionOption, ToolAsk, UserInputAnswer,
    UserInputQuestion,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::wire::{Wire, fail};
use super::{Event, opaque};
use crate::HarnessError;

const TURN_FRAMES: usize = 8192;
const TURN_BYTES: usize = 2 * 1024 * 1024;
const TOOLS: usize = 256;
const PERMISSIONS: usize = 256;
const OPTIONS: usize = 16;

pub(super) struct Turn {
    provider: &'static str,
    nonce: String,
    frames: usize,
    bytes: usize,
    tools: HashMap<String, Tool>,
    answered: HashSet<String>,
    pending: Option<Permission>,
}

struct Tool {
    title: String,
    finished: bool,
}

struct Permission {
    local_id: String,
    rpc_id: Value,
    allowed_options: Vec<String>,
}

impl Turn {
    pub(super) fn new(provider: &'static str) -> Self {
        Self {
            provider,
            nonce: uuid::Uuid::new_v4().to_string(),
            frames: 0,
            bytes: 0,
            tools: HashMap::new(),
            answered: HashSet::new(),
            pending: None,
        }
    }

    pub(super) fn all_tools_settled(&self) -> bool {
        self.tools.values().all(|tool| tool.finished)
    }

    pub(super) fn count_frame(&mut self) -> Result<(), HarnessError> {
        self.frames += 1;
        if self.frames > TURN_FRAMES {
            return Err(fail("external turn exceeded its ACP event limit"));
        }
        Ok(())
    }

    async fn emit(tx: &mpsc::Sender<Event>, event: AgentEvent) -> Result<(), HarnessError> {
        tx.send(Ok(event))
            .await
            .map_err(|_| fail("external chat closed"))
    }

    pub(super) async fn update(
        &mut self,
        value: &Value,
        tx: &mpsc::Sender<Event>,
    ) -> Result<(), HarnessError> {
        let kind = value
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .ok_or_else(|| fail("invalid session update"))?;
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let content = value
                    .get("content")
                    .ok_or_else(|| fail("missing external message content"))?;
                if content.get("type").and_then(Value::as_str) != Some("text") {
                    // No resource reads, image fetch, execution or native cards.
                    return Ok(());
                }
                let raw = content
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| fail("invalid external message text"))?;
                self.account_bytes(raw.len())?;
                let delta = safe_text(raw, raw.len(), true);
                if delta.is_empty() {
                    return Ok(());
                }
                let message_id = format!("acp:{}", self.nonce);
                let event = if kind == "agent_message_chunk" {
                    AgentEvent::Text {
                        message_id,
                        part_id: "answer".into(),
                        delta,
                        subagent: None,
                    }
                } else {
                    AgentEvent::Reasoning {
                        message_id,
                        part_id: "reasoning".into(),
                        delta,
                        subagent: None,
                    }
                };
                Self::emit(tx, event).await?;
            }
            "tool_call" | "tool_call_update" => self.tool(value, kind == "tool_call", tx).await?,
            // No user-message replay, agent-auth side effects, plan approvals,
            // host-executed links, or legacy vendor-specific extensions.
            _ => {}
        }
        Ok(())
    }

    fn account_bytes(&mut self, len: usize) -> Result<(), HarnessError> {
        self.bytes = self.bytes.saturating_add(len);
        if self.bytes > TURN_BYTES {
            return Err(fail("external turn exceeded its display size limit"));
        }
        Ok(())
    }

    async fn tool(
        &mut self,
        value: &Value,
        start: bool,
        tx: &mpsc::Sender<Event>,
    ) -> Result<(), HarnessError> {
        let id = field_id(value, "toolCallId")?;
        let tool_id = format!("acp:{}:{id}", self.nonce);
        let title = value
            .get("title")
            .and_then(Value::as_str)
            .map(|s| safe_text(s, 240, false));
        if start {
            if self.tools.len() >= TOOLS || self.tools.contains_key(id) {
                return Err(fail("duplicate or excess external tool call"));
            }
            let title = title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Tool call".into());
            // Neither the vendor name nor its authored title is a native tool
            // identifier. Never copy rawInput/Output, diffs, images, or receipts.
            Self::emit(
                tx,
                AgentEvent::ToolStarted {
                    tool_id: tool_id.clone(),
                    name: format!("{}: {title}", self.provider),
                    input_bytes: 0,
                    detail: String::new(),
                    label: title.clone(),
                    subagent: None,
                    kind: None,
                },
            )
            .await?;
            self.tools.insert(
                id.to_owned(),
                Tool {
                    title,
                    finished: false,
                },
            );
        } else {
            let tool = self
                .tools
                .get_mut(id)
                .ok_or_else(|| fail("update for an unknown external tool"))?;
            if tool.finished {
                // Vendors may report a display-only change after terminal;
                // never reopen or emit a second terminal for the same call.
                return Ok(());
            }
            if let Some(title) = title
                .filter(|s| !s.trim().is_empty())
                .filter(|s| s != &tool.title)
            {
                tool.title = title.clone();
                Self::emit(
                    tx,
                    AgentEvent::ToolLabel {
                        tool_id: tool_id.clone(),
                        label: title,
                        subagent: None,
                    },
                )
                .await?;
            }
        }
        let is_error = match value.get("status").and_then(Value::as_str) {
            Some("completed") => false,
            Some("failed") => true,
            _ => return Ok(()),
        };
        let mut output = String::new();
        if let Some(items) = value.get("content").and_then(Value::as_array) {
            for item in items.iter().take(16) {
                if item.get("type").and_then(Value::as_str) != Some("content")
                    || item.pointer("/content/type").and_then(Value::as_str) != Some("text")
                {
                    continue;
                }
                if let Some(raw) = item.pointer("/content/text").and_then(Value::as_str) {
                    let left = 2048usize.saturating_sub(output.len());
                    if left == 0 {
                        break;
                    }
                    output.push_str(&safe_text(raw, left, true));
                }
            }
        }
        self.account_bytes(output.len())?;
        let tool = self
            .tools
            .get_mut(id)
            .ok_or_else(|| fail("unknown external tool"))?;
        tool.finished = true;
        let mut summary = if is_error {
            "External agent reported a tool failure".to_owned()
        } else {
            "External agent reported tool completion".to_owned()
        };
        if !output.trim().is_empty() {
            summary.push_str(":\n");
            summary.push_str(&output);
        }
        Self::emit(
            tx,
            AgentEvent::ToolFinished {
                tool_id,
                summary,
                output_bytes: output.len() as u64,
                is_error,
                images: Vec::new(),
                output_tail: String::new(),
                subagent: None,
                diff: None,
                duration_ms: None,
            },
        )
        .await
    }

    pub(super) async fn permission(
        &mut self,
        wire: &mut Wire,
        rpc_id: &Value,
        params: &Value,
        tx: &mpsc::Sender<Event>,
        mode: keel_proto::PermissionMode,
    ) -> Result<(), HarnessError> {
        let rpc_key = rpc_id.to_string();
        if self.answered.len() >= PERMISSIONS {
            return Err(fail("too many external permission requests"));
        }
        if !self.answered.insert(rpc_key) {
            // Reusing the active request ID makes correlation ambiguous.
            return Err(fail("external agent reused a permission request ID"));
        }
        let Some((title, args, options)) = self.checked_permission(params) else {
            return wire.deny("session/request_permission", rpc_id).await;
        };
        if self.pending.is_some() {
            return wire.deny("session/request_permission", rpc_id).await;
        }
        // Only answer the validated, single-use option. Never change vendor policy.
        if mode == keel_proto::PermissionMode::FullAccess
            && let Some(once) = options.iter().find(|o| o.role == OptionRole::AllowOnce)
        {
            return wire
                .reply(
                    rpc_id,
                    json!({"outcome":{
                        "outcome":"selected","optionId":once.id
                    }}),
                )
                .await;
        }
        let local_id = format!("acp-permission:{}", uuid::Uuid::new_v4());
        let mut question = UserInputQuestion::new(
            local_id.clone(),
            QuestionKind::Select,
            format!("Allow {} to run this tool once?", self.provider),
            options,
            true,
        );
        question.tool = Some(ToolAsk {
            name: title,
            source: Some(self.provider.to_owned()),
            description: Some("This action is handled by the external agent.".to_owned()),
            args,
        });
        let allowed_options = question.options.iter().map(|o| o.id.clone()).collect();
        self.pending = Some(Permission {
            local_id: local_id.clone(),
            rpc_id: rpc_id.clone(),
            allowed_options,
        });
        Self::emit(
            tx,
            AgentEvent::Question {
                id: local_id,
                questions: vec![question],
                subagent: None,
            },
        )
        .await
    }

    fn checked_permission(
        &self,
        params: &Value,
    ) -> Option<(String, Vec<(String, String)>, Vec<QuestionOption>)> {
        let tool = params.get("toolCall")?;
        let id = field_id(tool, "toolCallId").ok()?;
        if self.tools.get(id).is_some_and(|tool| tool.finished) {
            return None;
        }
        let title = tool
            .get("title")
            .and_then(Value::as_str)
            .map(|s| safe_text(s, 240, false))
            .or_else(|| self.tools.get(id).map(|tool| tool.title.clone()))?;
        if title.trim().is_empty() {
            return None;
        }
        let options = params.get("options")?.as_array()?;
        if options.is_empty() || options.len() > OPTIONS {
            return None;
        }
        let mut ids = HashSet::new();
        let mut accepted = Vec::new();
        for value in options {
            let id = field_id(value, "optionId").ok()?;
            if !ids.insert(id) {
                return None;
            }
            let (role, label) = match value.get("kind").and_then(Value::as_str) {
                Some("allow_once") => (OptionRole::AllowOnce, "Allow once"),
                Some("reject_once") => (OptionRole::RejectOnce, "Reject once"),
                _ => continue,
            };
            if accepted.iter().any(|o: &QuestionOption| o.role == role) {
                // Two different effects with an identical presentation are ambiguous.
                return None;
            }
            accepted.push(QuestionOption::new(id, label).with_role(role));
        }
        if !accepted.iter().any(|o| o.role == OptionRole::AllowOnce)
            || !accepted.iter().any(|o| o.role == OptionRole::RejectOnce)
        {
            return None;
        }
        // Preserve the actual displayed target/command; only reviewable fields
        // are presented, and we don't approve with a shortened command/path.
        let mut args = Vec::new();
        if let Some(input) = tool.get("rawInput").and_then(Value::as_object) {
            for key in ["path", "filePath", "command", "cmd", "url", "cwd"] {
                if let Some(value) = input.get(key) {
                    let raw = value.as_str()?;
                    let shown = safe_text(raw, 1024, false);
                    if raw != shown {
                        return None;
                    }
                    args.push((key.to_owned(), shown));
                }
            }
        }
        // Attach vendor-supplied resource locations as plain text only.
        if let Some(locations) = tool.get("locations").and_then(Value::as_array) {
            if locations.len() > 8 {
                return None;
            }
            for location in locations {
                let raw = location.get("path")?.as_str()?;
                let shown = safe_text(raw, 512, false);
                if raw != shown {
                    return None;
                }
                if !args.iter().any(|(_, path)| path == &shown) {
                    args.push(("path".into(), shown));
                }
            }
        }
        Some((title, args, accepted))
    }

    pub(super) async fn answer(
        &mut self,
        wire: &mut Wire,
        answers: Vec<UserInputAnswer>,
    ) -> Result<(), HarnessError> {
        let Some(pending) = self.pending.as_ref() else {
            return Ok(());
        };
        let [answer] = answers.as_slice() else {
            return Ok(());
        };
        if answer.question_id != pending.local_id
            || answer.kind != QuestionKind::Select
            || !pending.allowed_options.contains(&answer.value)
        {
            return Ok(());
        }
        let pending = self
            .pending
            .take()
            .ok_or_else(|| fail("permission no longer pending"))?;
        wire.reply(
            &pending.rpc_id,
            json!({"outcome":{
                "outcome":"selected","optionId":answer.value,
            }}),
        )
        .await
    }

    pub(super) async fn cancel_permissions(&mut self, wire: &mut Wire) -> Result<(), HarnessError> {
        if let Some(pending) = self.pending.take() {
            wire.deny("session/request_permission", &pending.rpc_id)
                .await?;
        }
        Ok(())
    }
}

fn field_id<'a>(value: &'a Value, key: &str) -> Result<&'a str, HarnessError> {
    opaque(
        value
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| fail("missing external identifier"))?,
    )
}

pub(super) fn safe_text(input: &str, max: usize, multiline: bool) -> String {
    let mut result = String::new();
    for c in input.chars() {
        if c.is_control() && !(multiline && (c == '\n' || c == '\t')) {
            continue;
        }
        if matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{E0000}'..='\u{E007F}')
        {
            continue;
        }
        if result.len() + c.len_utf8() > max {
            break;
        }
        result.push(c);
    }
    result
}
