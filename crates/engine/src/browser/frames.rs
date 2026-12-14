//! Leases on the existing local socket. The editor, not the socket process, writes the board.
use super::{BrowserHost, REQUEST_TIMEOUT, token_matches};
use crate::Engine;
use keel_proto::{
    SubscribeEvent,
    design_frames::{ARG_BYTES, FrameOp, PREVIEWS_PER_RUN, PreviewArgs},
};
use keel_rpc::Outbound;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::oneshot;

#[derive(Clone, Debug)]
pub(crate) struct FrameOrigin {
    pub chat: String,
    pub run: String,
    pub confirm: bool,
}

#[derive(Clone)]
pub(crate) struct FrameLease {
    pub origin: FrameOrigin,
    pub op: FrameOp,
    pub frame_id: Option<u64>,
    pub outbound: Outbound,
}

struct Waiting {
    lease: FrameLease,
    claimed: bool,
    reply: oneshot::Sender<Result<Value, String>>,
}

#[derive(Default)]
pub(super) struct Frames {
    grants: Mutex<HashMap<String, Grant>>,
    pending: Mutex<HashMap<String, Waiting>>,
}

struct Grant {
    handle: String,
    active: Option<(String, String, PathBuf)>,
    previews: u8,
}

fn secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

impl BrowserHost {
    pub(crate) fn start_frame_run(&self, socket: &Path, chat: &str, run: &str) -> Option<String> {
        let mut grants = self
            .inner
            .frames
            .grants
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let grant = grants.entry(chat.to_owned()).or_insert_with(|| Grant {
            handle: secret(),
            active: None,
            previews: 0,
        });
        let path = keel_proto::design_frames::grant_path(socket, &grant.handle)?;
        let token = secret();
        grant.active = None;
        keel_harness::write_private(&path, &token).ok()?;
        grant.active = Some((run.to_owned(), token, path));
        grant.previews = 0;
        Some(grant.handle.clone())
    }

    pub(crate) fn finish_frame_run(&self, chat: &str, run: &str) {
        let mut grants = self
            .inner
            .frames
            .grants
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(grant) = grants.get_mut(chat)
            && grant
                .active
                .as_ref()
                .is_some_and(|(active, _, _)| active == run)
            && let Some((_, _, path)) = grant.active.take()
        {
            let _ = std::fs::remove_file(path);
        }
        let mut pending = self
            .inner
            .frames
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        pending.retain(|_, r| r.lease.origin.chat != chat || r.lease.origin.run != run);
    }

    pub(super) fn frame_socket_run(&self, chat: &str, token: &str) -> Option<String> {
        let grants = self
            .inner
            .frames
            .grants
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let (run, expected, _) = grants.get(chat)?.active.as_ref()?;
        token_matches(token, expected).then(|| run.clone())
    }

    fn count_frame_preview(&self, chat: &str, run: &str) -> Result<(), String> {
        let mut grants = self
            .inner
            .frames
            .grants
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let grant = grants
            .get_mut(chat)
            .filter(|g| g.active.as_ref().is_some_and(|(r, _, _)| r == run))
            .ok_or("The preview grant no longer belongs to the active turn.")?;
        if grant.previews >= PREVIEWS_PER_RUN {
            return Err(
                "Preview limit reached for this turn. Use the images already returned.".into(),
            );
        }
        grant.previews += 1;
        Ok(())
    }

    pub(super) async fn call_frame(
        &self,
        engine: &Engine,
        chat: &str,
        run: &str,
        op: FrameOp,
        args: Value,
    ) -> Result<Value, String> {
        if !args.is_object() || args.to_string().len() > ARG_BYTES || args.get("action").is_some() {
            return Err("Invalid frame arguments; pass a bounded tool arguments object.".into());
        }
        let frame_id = args
            .get("frame_id")
            .and_then(Value::as_u64)
            .filter(|&id| id > 0);
        if matches!(
            op,
            FrameOp::Edit | FrameOp::Inspect | FrameOp::Reference | FrameOp::Preview
        ) && frame_id.is_none()
        {
            return Err("frame_id must be a valid frame ID.".into());
        }
        if op == FrameOp::Reference && args.as_object().is_none_or(|o| o.len() != 1) {
            return Err("frame_reference takes only frame_id.".into());
        }
        let origin = engine.frame_origin(chat, run, op)?;
        if op == FrameOp::Preview {
            let preview: PreviewArgs = serde_json::from_value(args.clone()).map_err(
                |_| "Expected frame_id and, optionally, a frame-local crop and max_side.",
            )?;
            preview.validate()?;
            self.count_frame_preview(chat, run)?;
        }

        let (stream, outbound) = {
            let client = self.inner.client.lock().unwrap_or_else(|p| p.into_inner());
            let client = client
                .as_ref()
                .filter(|c| !c.outbound.is_closed())
                .ok_or("Open the originating chat in the Keel desktop app to use Design Frames.")?;
            (client.stream.clone(), client.outbound.clone())
        };
        let request_id = format!("fr_{}", uuid::Uuid::new_v4().simple());
        let (reply, wait) = oneshot::channel();
        {
            let mut pending = self
                .inner
                .frames
                .pending
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if pending.values().any(|r| r.lease.origin.chat == chat) {
                return Err("Another Design Frames request is still active for this chat.".into());
            }
            pending.insert(
                request_id.clone(),
                Waiting {
                    lease: FrameLease {
                        origin: origin.clone(),
                        op,
                        frame_id,
                        outbound: outbound.clone(),
                    },
                    claimed: false,
                    reply,
                },
            );
        }
        let guard = ForgetFrame {
            host: self,
            id: request_id.clone(),
        };
        let event = keel_proto::RpcStreamItem {
            stream,
            event: SubscribeEvent::DesignFrameRequest {
                request_id,
                chat: chat.to_owned(),
                op,
                args,
                confirm: origin.confirm,
            },
        };
        let message = serde_json::to_string(&event).map_err(|e| e.to_string())?;
        // Use the connection that owns this lease even if a second window subscribes.
        outbound.push(&message);
        let result = match tokio::time::timeout(REQUEST_TIMEOUT, wait).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("Design Frames request cancelled.".into()),
            Err(_) => Err("Design Frames request expired without an answer.".into()),
        };
        drop(guard);
        result
    }

    pub(crate) fn frame_lease(&self, id: &str, outbound: &Outbound) -> Option<FrameLease> {
        let pending = self
            .inner
            .frames
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let request = pending.get(id)?;
        request
            .lease
            .outbound
            .same_connection(outbound)
            .then(|| request.lease.clone())
    }

    pub(crate) fn claim_frame(&self, id: &str, outbound: &Outbound) -> bool {
        let mut pending = self
            .inner
            .frames
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(request) = pending.get_mut(id) else {
            return false;
        };
        if request.claimed || !request.lease.outbound.same_connection(outbound) {
            return false;
        }
        request.claimed = true;
        true
    }

    pub(crate) fn consume_frame(
        &self,
        id: &str,
        outbound: &Outbound,
        require_claim: bool,
    ) -> Option<(FrameLease, oneshot::Sender<Result<Value, String>>)> {
        let mut pending = self
            .inner
            .frames
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if !pending.get(id).is_some_and(|r| {
            r.lease.outbound.same_connection(outbound) && (r.claimed || !require_claim)
        }) {
            return None;
        }
        let waiting = pending.remove(id)?;
        Some((waiting.lease, waiting.reply))
    }

    pub(crate) fn cancel_frames_for_chat(&self, chat: &str) {
        self.inner
            .frames
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, wait| wait.lease.origin.chat != chat);
    }
}

struct ForgetFrame<'a> {
    host: &'a BrowserHost,
    id: String,
}
impl Drop for ForgetFrame<'_> {
    fn drop(&mut self) {
        self.host
            .inner
            .frames
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
    }
}

pub(super) fn denied(id: &Value) -> Value {
    json!({"id":id,"error":{"message":"Unauthorized Design Frames request."}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_grants_cannot_be_reused_on_the_same_or_another_chat() {
        let folder =
            std::env::temp_dir().join(format!("keel-frame-grants-{}", uuid::Uuid::new_v4()));
        let socket = folder.join("browser.sock");
        let host = BrowserHost::default();
        let handle = host.start_frame_run(&socket, "chat-a", "run-1").unwrap();
        let path = keel_proto::design_frames::grant_path(&socket, &handle).unwrap();
        let first = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            host.frame_socket_run("chat-a", &first).as_deref(),
            Some("run-1")
        );
        assert_eq!(host.frame_socket_run("chat-a", &handle), None);
        assert_eq!(host.frame_socket_run("chat-b", &first), None);
        host.finish_frame_run("chat-a", "run-1");
        assert_eq!(host.frame_socket_run("chat-a", &first), None);
        assert!(!path.exists());
        assert_eq!(
            host.start_frame_run(&socket, "chat-a", "run-2"),
            Some(handle)
        );
        let next = std::fs::read_to_string(&path).unwrap();
        assert_ne!(first, next);
        assert_eq!(host.frame_socket_run("chat-a", &first), None);
        assert_eq!(
            host.frame_socket_run("chat-a", &next).as_deref(),
            Some("run-2")
        );
        host.finish_frame_run("chat-a", "run-1");
        assert_eq!(
            host.frame_socket_run("chat-a", &next).as_deref(),
            Some("run-2")
        );
        host.finish_frame_run("chat-a", "run-2");
        std::fs::remove_dir(path.parent().unwrap()).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn only_subscribed_connection_can_claim_once_then_consume() {
        let host = BrowserHost::default();
        let (outbound, _rx) = Outbound::pair();
        let (other, _other_rx) = Outbound::pair();
        let (reply, _wait) = oneshot::channel();
        host.inner.frames.pending.lock().unwrap().insert(
            "a".into(),
            Waiting {
                lease: FrameLease {
                    origin: FrameOrigin {
                        chat: "c".into(),
                        run: "r".into(),
                        confirm: true,
                    },
                    op: FrameOp::Create,
                    outbound: outbound.clone(),
                    frame_id: None,
                },
                claimed: false,
                reply,
            },
        );
        assert!(host.frame_lease("a", &other).is_none());
        assert!(host.consume_frame("a", &outbound, true).is_none());
        assert!(!host.claim_frame("a", &other));
        assert!(host.claim_frame("a", &outbound));
        assert!(!host.claim_frame("a", &outbound));
        assert!(host.consume_frame("a", &other, true).is_none());
        assert!(host.consume_frame("a", &outbound, true).is_some());
        assert!(host.consume_frame("a", &outbound, true).is_none());
    }
}
