//! The desktop Design Frames request is tied to a live local run. A rendered
//! frame tag is never inferred from model text/tool JSON, and stays out of the
//! transcript until the originating turn successfully finishes.
use super::{Engine, State, failure, success};
use crate::browser::frames::{FrameLease, FrameOrigin};
use base64::Engine as _;
use keel_proto::RpcErrorCode;
use keel_proto::design_frames::{FrameOp, FrameRef, PREVIEW_BASE64_BYTES, PREVIEW_MAX_SIDE};
use keel_rpc::Outbound;
use serde_json::{Value, json};

impl Engine {
    pub(crate) fn frame_origin(
        &self,
        chat: &str,
        expected_run: &str,
        op: FrameOp,
    ) -> Result<FrameOrigin, String> {
        let state = self.lock();
        let (_, run) = frame_access(&state, &self.inner.device_id, chat, op)?;
        if run.run_id != expected_run {
            return Err("The Design Frames grant belongs to another turn.".into());
        }
        let run_id = run.run_id.clone();
        let confirm = op.writes_board() && run.permission != keel_proto::PermissionMode::FullAccess;
        Ok(FrameOrigin {
            chat: chat.to_string(),
            run: run_id,
            confirm,
        })
    }

    fn check_frame_lease(
        &self,
        state: &State,
        lease: &FrameLease,
        confirmed: bool,
    ) -> Result<(), String> {
        let (_, run) = frame_access(state, &self.inner.device_id, &lease.origin.chat, lease.op)?;
        if run.run_id != lease.origin.run {
            return Err("The Design Frames request belongs to a turn that has ended.".into());
        }
        if lease.op.writes_board()
            && !confirmed
            && (lease.origin.confirm || run.permission != keel_proto::PermissionMode::FullAccess)
        {
            return Err("This board edit needs explicit approval.".into());
        }
        Ok(())
    }

    pub(super) fn rpc_frame_claim(&self, id: &str, params: &Value, outbound: &Outbound) -> String {
        let Some(request_id) = params["request_id"].as_str() else {
            return failure(id, RpcErrorCode::BadParams, "request_id is required");
        };
        let Some(lease) = self.inner.browser.frame_lease(request_id, outbound) else {
            return failure(
                id,
                RpcErrorCode::BadParams,
                "The Design Frames request expired.",
            );
        };
        let state = self.lock();
        if let Err(err) = self.check_frame_lease(&state, &lease, params["confirmed"] == true) {
            return failure(id, RpcErrorCode::BadParams, &err);
        }
        if !self.inner.browser.claim_frame(request_id, outbound) {
            return failure(
                id,
                RpcErrorCode::BadParams,
                "The Design Frames request was already handled.",
            );
        }
        success(id, json!({}))
    }

    pub(super) fn rpc_frame_complete(
        &self,
        id: &str,
        params: &Value,
        outbound: &Outbound,
    ) -> String {
        let Some(request_id) = params["request_id"].as_str() else {
            return failure(id, RpcErrorCode::BadParams, "request_id is required");
        };
        let error = params["error"].as_str();
        let Some((lease, reply)) =
            self.inner
                .browser
                .consume_frame(request_id, outbound, error.is_none())
        else {
            return failure(
                id,
                RpcErrorCode::BadParams,
                "No current claimed Design Frames request.",
            );
        };
        let result = if let Some(error) = error {
            Err(error.to_string())
        } else if let Some(result) = params.get("result").filter(|r| r.is_object()) {
            let mut state = self.lock();
            match self.check_frame_lease(&state, &lease, true) {
                Ok(()) if lease.op == FrameOp::Reference => {
                    self.queue_frame_reference(&mut state, &lease, result)
                }
                Ok(()) if lease.op == FrameOp::Preview => checked_preview(result, lease.frame_id),
                Ok(()) => Ok(result.clone()),
                Err(error) => Err(error),
            }
        } else {
            Err("Native editor did not return a Design Frames result.".into())
        };
        let _ = reply.send(result);
        success(id, json!({}))
    }

    pub(super) fn queue_frame_reference(
        &self,
        state: &mut State,
        lease: &FrameLease,
        result: &Value,
    ) -> Result<Value, String> {
        let mut frame: FrameRef = serde_json::from_value(result["frame"].clone())
            .map_err(|_| "Invalid frame reference returned by the native editor.")?;
        // The editor reply must not choose a chat scope. Do not even stage
        // a supplied scope, and keep the model-facing response unchanged.
        frame.board_chat_id = None;
        if !frame.valid() || Some(frame.id) != lease.frame_id {
            return Err("Native editor returned a mismatched frame reference.".into());
        }
        let live = state
            .live_run_mut(&lease.origin.chat, &lease.origin.run)
            .ok_or("The originating Design Frames turn has ended.")?;
        live.pending_frame_refs.push(frame.clone());
        // Acknowledging a staged reference must not claim it is already visible.
        Ok(json!({
            "frame": frame, "width": result["width"], "height": result["height"],
            "tag_queued": true
        }))
    }

    /// Called only at the successful turn boundary, after buffered assistant
    /// text was persisted. One message push exposes all queued native parts.
    pub(super) fn publish_frame_references(
        &self,
        state: &mut State,
        chat: &str,
        run: &str,
        turn_messages: &[String],
        now: i64,
    ) {
        let pending = state
            .live_run_mut(chat, run)
            .map(|live| std::mem::take(&mut live.pending_frame_refs))
            .unwrap_or_default();
        if pending.0.is_empty() {
            return;
        }
        let Some(doc) = state.store.session(chat) else {
            return;
        };
        let message = final_prose_message(&doc.view().messages, turn_messages)
            .unwrap_or_else(|| self.assistant_message(state, chat, run, now));
        let Some(doc) = state.store.session(chat) else {
            return;
        };
        if pending.append_to(doc, &message, chat) {
            state.dirty = true;
            self.push_message(state, chat, &message);
        }
    }
}

#[derive(Default)]
pub(super) struct PendingFrameRefs(Vec<FrameRef>);

impl PendingFrameRefs {
    fn push(&mut self, frame: FrameRef) {
        if let Some(existing) = self.0.iter_mut().find(|queued| queued.id == frame.id) {
            // A later call may reflect a rename or move. Keep its first
            // requested position while using the latest native metadata.
            *existing = frame;
        } else {
            self.0.push(frame);
        }
    }

    fn append_to(self, doc: &keel_doc::SessionDoc, message: &str, chat: &str) -> bool {
        let mut changed = false;
        for mut frame in self.0 {
            // The enclosing lease selected this run's board, not the model's
            // prose or a raw UI result. Publish only under that chat identity.
            frame.board_chat_id = Some(chat.to_owned());
            let id = format!("design-frame-{}", frame.id);
            let spec = json!({"component": "design_frame", "frame": frame}).to_string();
            match doc.put_ui(message, &id, &spec) {
                Ok(()) => changed = true,
                Err(error) => {
                    tracing::warn!(target: "keel_engine", %error, "could not append a completed frame reference")
                }
            }
        }
        changed
    }
}

pub(super) fn final_prose_message(
    messages: &[std::sync::Arc<keel_doc::MessageView>],
    turn: &[String],
) -> Option<String> {
    messages
        .iter()
        .rev()
        .find(|message| {
            message.role == "assistant"
                && !message.text.trim().is_empty()
                && turn.contains(&message.id)
        })
        .map(|message| message.id.clone())
}

fn checked_preview(result: &Value, frame_id: Option<u64>) -> Result<Value, String> {
    let frame: FrameRef =
        serde_json::from_value(result["frame"].clone()).map_err(|_| "Invalid preview frame.")?;
    if !frame.valid() || Some(frame.id) != frame_id || result["image_mime"] != "image/png" {
        return Err("Preview did not match the requested frame.".into());
    }
    let data = result["image_base64"]
        .as_str()
        .filter(|s| (32..=PREVIEW_BASE64_BYTES).contains(&s.len()))
        .ok_or("Preview exceeded the bounded PNG transport.")?;
    let header = base64::engine::general_purpose::STANDARD
        .decode(&data.as_bytes()[..32])
        .map_err(|_| "Preview PNG data is invalid.")?;
    let expected = |key: &str, start: usize| {
        result[key].as_u64().is_some_and(|value| {
            (1..=u64::from(PREVIEW_MAX_SIDE)).contains(&value)
                && value
                    == u64::from(u32::from_be_bytes(
                        header[start..start + 4].try_into().unwrap(),
                    ))
        })
    };
    if !header.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        || !expected("image_width", 16)
        || !expected("image_height", 20)
    {
        return Err("Preview PNG geometry could not be verified.".into());
    }
    Ok(result.clone())
}

fn frame_access<'a>(
    state: &'a State,
    device: &str,
    chat: &str,
    op: FrameOp,
) -> Result<(bool, &'a super::Live), String> {
    let row = state
        .store
        .registry()
        .view()
        .chats
        .into_iter()
        .find(|r| r.id == chat && r.device_id == device)
        .ok_or("Design Frames is only available in the originating local chat.")?;
    if row.plan_mode && !op.allowed_in_plan() {
        return Err("This Design Frames action is unavailable in Plan mode.".into());
    }
    let Some([run]) = state.live.get(chat).map(Vec::as_slice) else {
        return Err("Design Frames requires a single active run in the originating chat.".into());
    };
    if run.interrupt_sent || run.watchdog || run.bot_id.is_some() || run.permission_modes.is_empty()
    {
        return Err("Design Frames is unavailable for this run.".into());
    }
    Ok((row.plan_mode, run))
}
