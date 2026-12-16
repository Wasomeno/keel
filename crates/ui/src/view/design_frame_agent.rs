//! Local UI endpoint for the authenticated engine's Design Frames lease. The
//! request only uses the current native editor and never navigates the window.
use gpui::{AppContext, Context, PromptLevel, Window};
use keel_proto::{
    SubscribeEvent,
    design_frames::{FrameOp, PreviewArgs},
};
use keel_rpc::RpcClient;
use serde_json::{Value, json};

use super::KeelWindow;
use crate::design_frames::{
    DesignAgentRequest, FRAME_CHAT_NOT_VISIBLE as NOT_VISIBLE, PreviewJob, frame_chat_visible,
    with_visible_frame_chat,
};

struct Request {
    id: String,
    chat: String,
    op: FrameOp,
    args: Value,
    confirm: bool,
}

enum NativeRequest {
    Editor(DesignAgentRequest),
    Preview(PreviewArgs),
}

enum NativeResult {
    Ready(Value),
    Preview(PreviewJob),
}

impl KeelWindow {
    pub(super) fn on_design_frame_request(&self, event: SubscribeEvent, cx: &mut Context<Self>) {
        let SubscribeEvent::DesignFrameRequest {
            request_id,
            chat,
            op,
            args,
            confirm,
        } = event
        else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        let req = Request {
            id: request_id,
            chat,
            op,
            args,
            confirm,
        };
        self.agent_defer(cx, move |this, window, cx| {
            this.run_frame_request(req, client, window, cx)
        });
    }

    fn frame_chat_visible(&self, chat: &str) -> bool {
        frame_chat_visible(
            chat,
            self.current_chat.as_deref(),
            self.settings_surface.is_open(),
        )
    }

    fn run_frame_request(
        &mut self,
        req: Request,
        client: RpcClient,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.frame_chat_visible(&req.chat) {
            cx.spawn(async move |_, _| reply(&client, &req.id, Err(NOT_VISIBLE.into())).await)
                .detach();
            return;
        }
        let detail = req.confirm.then(|| confirmation_detail(req.op, &req.args));
        let request = decode_native_request(req.op, req.args);
        let confirmation = if req.confirm && request.is_ok() {
            Some(window.prompt(
                PromptLevel::Warning,
                "Allow this Design Frames edit?",
                detail.as_deref(),
                &["Cancel", "Allow once"],
                cx,
            ))
        } else {
            None
        };
        cx.spawn_in(window, async move |this, cx| {
            let request = match request {
                Ok(request) => request,
                Err(error) => return reply(&client, &req.id, Err(error)).await,
            };
            let confirmed = if let Some(answer) = confirmation {
                if answer.await.ok() != Some(1) {
                    return reply(
                        &client,
                        &req.id,
                        Err("Design Frames edit not approved.".into()),
                    )
                    .await;
                }
                true
            } else {
                false
            };
            if let Err(error) = client
                .call(
                    "design_frame_claim",
                    json!({
                        "request_id":req.id, "confirmed":confirmed,
                    }),
                )
                .await
            {
                return reply(&client, &req.id, Err(error)).await;
            }
            // Selection can change while a prompt or the claim is pending.
            // No board access before this second check; never open a tab here.
            let result = this
                .update_in(cx, |this, window, cx| {
                    let active = this.current_chat.clone();
                    with_visible_frame_chat(
                        &req.chat,
                        active.as_deref(),
                        this.settings_surface.is_open(),
                        || {
                            let editor = this.design_editor(window, cx).ok_or_else(|| NOT_VISIBLE.to_string())?;
                            editor.update(cx, |editor, cx| match request {
                                NativeRequest::Preview(args) => editor.preview_job(args, cx).map(NativeResult::Preview),
                                NativeRequest::Editor(request) => editor.run_design_agent(request, window, cx)
                                    .map(|mut result| {
                                        if req.op == FrameOp::Reference {
                                            result = json!({"frame":result["frame"],"width":result["width"],"height":result["height"]});
                                        }
                                        NativeResult::Ready(result)
                                    }),
                            })
                        },
                    )
                })
                .unwrap_or_else(|_| Err("Keel's editor was closed.".into()));
            let result = match result {
                Ok(NativeResult::Ready(value)) => Ok(value),
                Ok(NativeResult::Preview(job)) => {
                    let value = cx.background_spawn(async move { job() }).await;
                    let visible = this.update_in(cx, |this, _, _| this.frame_chat_visible(&req.chat))
                        .unwrap_or(false);
                    if visible { value } else { Err(NOT_VISIBLE.into()) }
                }
                Err(error) => Err(error),
            };
            reply(&client, &req.id, result).await;
        })
        .detach();
    }
}

fn decode_native_request(op: FrameOp, args: Value) -> Result<NativeRequest, String> {
    if op == FrameOp::Preview {
        let args: PreviewArgs = serde_json::from_value(args)
            .map_err(|_| "Expected frame_id and, optionally, a frame-local crop and max_side.")?;
        args.validate()?;
        return Ok(NativeRequest::Preview(args));
    }
    decode_editor_request(op, args).map(NativeRequest::Editor)
}

fn decode_editor_request(op: FrameOp, mut args: Value) -> Result<DesignAgentRequest, String> {
    let obj = args
        .as_object_mut()
        .ok_or("Expected a frame arguments object.")?;
    if obj.contains_key("action") {
        return Err("An action field is not allowed.".into());
    }
    obj.insert("action".into(), json!(op.editor_action()));
    serde_json::from_value(args)
        .map_err(|_| "Frame arguments do not match the native editor schema.".into())
}

fn confirmation_detail(op: FrameOp, args: &Value) -> String {
    let mut stack: Vec<&Value> = Vec::new();
    stack.extend(args["children"].as_array().into_iter().flatten());
    let groups = args["append"].as_array().into_iter().flatten();
    for group in groups {
        stack.extend(group["children"].as_array().into_iter().flatten());
    }
    let mut added = 0;
    while let Some(layer) = stack.pop() {
        added += 1;
        stack.extend(layer["children"].as_array().into_iter().flatten());
    }
    let edited =
        args["edits"].as_array().map_or(0, Vec::len) + usize::from(args["patch"].is_object());
    match op {
        FrameOp::Create => {
            let name: String = args["name"]
                .as_str()
                .unwrap_or("Frame")
                .chars()
                .filter(|c| !c.is_control())
                .take(65)
                .collect();
            format!("Create “{name}” with {added} editable layers on your local board.")
        }
        FrameOp::Edit => format!(
            "Change frame #{}: edit {edited} layers and add {added}.",
            args["frame_id"].as_u64().unwrap_or(0)
        ),
        _ => "Allow access to your local Design Frames board?".into(),
    }
}

async fn reply(client: &RpcClient, id: &str, result: Result<Value, String>) {
    let params = match result {
        Ok(result) => json!({"request_id":id,"result":result}),
        Err(error) => json!({"request_id":id,"error":error}),
    };
    let _ = client.call("design_frame_complete", params).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_create_and_reference_decode_but_action_override_does_not() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../../docs/design-frames-webpage.json"))
                .unwrap();
        assert!(matches!(
            decode_editor_request(FrameOp::Create, fixture),
            Ok(DesignAgentRequest::CreateFrame(_))
        ));
        assert!(matches!(
            decode_editor_request(FrameOp::Reference, json!({"frame_id":17})),
            Ok(DesignAgentRequest::InspectFrame { frame_id: 17, .. })
        ));
        assert!(
            decode_editor_request(
                FrameOp::Inspect,
                json!({"action":"create_frame","frame_id":17})
            )
            .is_err()
        );
    }
}
