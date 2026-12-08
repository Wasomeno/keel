use keel_doc::{ARCHIVE_MESSAGE_ID, MessageView};
use keel_proto::rpc::{CreatedSidechat, SidechatSource};

use super::*;

const CONTEXT_BYTES: usize = 24 * 1024;
const TRUNCATED: &str = "[Earlier parent text omitted]\n";

#[derive(serde::Deserialize)]
struct SidechatRequest {
    parent_chat_id: String,
    message_id: Option<String>,
}

impl Engine {
    pub(super) fn rpc_create_sidechat(&self, id: &str, params: &Value) -> String {
        let Ok(source) = serde_json::from_value::<SidechatRequest>(params.clone()) else {
            return failure(id, RpcErrorCode::BadParams, "bad params");
        };
        match self.create_sidechat(source) {
            Ok(created) => success(id, created),
            Err(err) => engine_failure(id, err),
        }
    }

    fn create_sidechat(&self, request: SidechatRequest) -> Result<CreatedSidechat, EngineError> {
        let mut state = self.lock();
        let registry = state.store.registry().view();
        let parent = registry
            .chats
            .iter()
            .find(|chat| chat.id == request.parent_chat_id)
            .cloned()
            .ok_or(EngineError::UnknownChat)?;
        if parent.device_id != self.inner.device_id {
            return Err(EngineError::NotHost);
        }
        if parent.sidechat_source.is_some() || self.bots().by_chat_id(&parent.id).is_some() {
            return Err(EngineError::BadParams(
                "sidechats can only start in regular chats".into(),
            ));
        }
        if request.message_id.is_none()
            && let Some((chat, source)) = registry
                .chats
                .iter()
                .filter_map(|chat| chat.sidechat_source.as_ref().map(|source| (chat, source)))
                .filter(|(_, source)| source.parent_chat_id == parent.id)
                .max_by_key(|(chat, _)| (chat.last_message_at, &chat.id))
        {
            return Ok(CreatedSidechat {
                chat_id: chat.id.clone(),
                source: source.clone(),
            });
        }
        let doc = state
            .store
            .load_session(&parent.id)?
            .ok_or(EngineError::UnknownChat)?;
        let view = doc.view();
        let eligible = |message: &MessageView| {
            visible_text_message(message)
                && !(message.role == "assistant"
                    && state
                        .live
                        .get(&parent.id)
                        .is_some_and(|runs| {
                            runs.iter().any(|run| run.turn_messages.contains(&message.id))
                        }))
        };
        let index = if let Some(message_id) = request.message_id {
            let index = view
                .messages
                .iter()
                .position(|message| message.id == message_id)
                .ok_or_else(|| EngineError::BadParams("source message not found".into()))?;
            if !eligible(&view.messages[index]) {
                return Err(EngineError::BadParams(
                    "start a sidechat from a user message or completed assistant message".into(),
                ));
            }
            Some(index)
        } else {
            view.messages
                .iter()
                .rposition(|message| eligible(message) && !message.text.trim().is_empty())
        };
        let source = SidechatSource {
            parent_chat_id: parent.id.clone(),
            message_id: index
                .map(|index| view.messages[index].id.clone())
                .unwrap_or_default(),
        };
        let context = index
            .map(|index| snapshot(&view.messages[..=index]))
            .unwrap_or_default();
        let projects = self.projects();
        let project = projects.chats.get(&parent.id);
        let harness = parse_harness(&parent.harness)
            .ok_or_else(|| EngineError::BadParams("unknown parent harness".into()))?;
        let now = self.now();
        let mut child = parent;
        child.id = Uuid::new_v4().to_string();
        child.sidechat_source = Some(source.clone());
        child.title = "Sidechat".into();
        child.archived = false;
        child.plan_mode = false;
        child.last_seen_at = now;
        child.last_message_at = now;
        child.last_message_preview.clear();
        child.status = "idle".into();
        child.usage = Default::default();
        let data_dir = compute_data_dir(&self.inner.profile);
        if registry.spaces.iter().any(|space| {
            space.id == child.space_id
                && repo::is_scratch_space_path(&data_dir, Path::new(&space.path))
        }) {
            let dir = repo::scratch_root(&data_dir).join(&child.id);
            std::fs::create_dir_all(&dir).map_err(|err| {
                EngineError::BadParams(format!("cannot create scratch folder: {err}"))
            })?;
            child.cwd = dir
                .canonicalize()
                .unwrap_or(dir)
                .to_string_lossy()
                .into_owned();
        }
        state.store.create_session(NewSession {
            chat_id: child.id.clone(),
            host_device: child.device_id.clone(),
            space_id: child.space_id.clone(),
            harness,
            cwd: child.cwd.clone(),
            model: child.model.clone(),
            reasoning: child.reasoning.clone(),
            native_session: String::new(),
            created_at: now,
        })?;
        if let Some(doc) = state.store.session(&child.id) {
            doc.seed_sidechat_context(&context, project)?;
        }
        state.store.registry().put_chat(&child)?;
        state.dirty = true;
        save(&mut state, now, false, self.inner.compaction_bytes)?;
        self.push_diff(
            &state,
            None,
            DocKind::Registry,
            &format!("chats.{}", child.id),
            chat_json(&child),
        );
        Ok(CreatedSidechat {
            chat_id: child.id,
            source,
        })
    }
}

fn visible_text_message(message: &MessageView) -> bool {
    message.id != ARCHIVE_MESSAGE_ID && matches!(message.role.as_str(), "user" | "assistant")
}

fn snapshot(messages: &[Arc<MessageView>]) -> String {
    let mut rows = Vec::new();
    let mut remaining = CONTEXT_BYTES - TRUNCATED.len();
    let mut truncated = false;
    for message in messages
        .iter()
        .rev()
        .filter(|message| visible_text_message(message))
    {
        let body = message.text.trim();
        if body.is_empty() {
            continue;
        }
        let label = if message.role == "user" {
            "User: "
        } else {
            "Assistant: "
        };
        let Some(available) = remaining.checked_sub(label.len() + 1) else {
            truncated = true;
            break;
        };
        if body.len() > available {
            if rows.is_empty() {
                let mut start = body.len() - available;
                while !body.is_char_boundary(start) {
                    start += 1;
                }
                rows.push(format!("{label}{}\n", &body[start..]));
            }
            truncated = true;
            break;
        }
        rows.push(format!("{label}{body}\n"));
        remaining = available - body.len();
    }
    let mut context = if truncated {
        TRUNCATED.to_string()
    } else {
        String::new()
    };
    context.extend(rows.into_iter().rev());
    context
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, role: &str, text: &str) -> Arc<MessageView> {
        Arc::new(MessageView {
            id: id.into(),
            role: role.into(),
            bot_id: None,
            created_at: 0,
            parts: Vec::new(),
            text: text.into(),
            attachments: Vec::new(),
        })
    }

    #[test]
    fn sidechat_snapshot_keeps_visible_text_in_order() {
        let rows = [
            message(ARCHIVE_MESSAGE_ID, "assistant", "archive"),
            message("u", "user", "first"),
            message("c", "control", "hidden"),
            message("a", "assistant", "second"),
        ];
        assert_eq!(snapshot(&rows), "User: first\nAssistant: second\n");
    }

    #[test]
    fn sidechat_snapshot_bounds_utf8_and_prioritizes_source() {
        let rows = [
            message("u", "user", "older"),
            message(
                "a",
                "assistant",
                &format!("{}end", "🐋".repeat(CONTEXT_BYTES)),
            ),
        ];
        let captured = snapshot(&rows);
        assert!(captured.starts_with(TRUNCATED));
        assert!(captured.ends_with("end\n"));
        assert!(!captured.contains("older"));
        assert!(captured.len() <= CONTEXT_BYTES);
    }
}
