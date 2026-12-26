//! In-flight tool calls for the current turn in the Design Frames dock.
use std::collections::HashMap;

use gpui::{AnyElement, IntoElement, div, prelude::*};
use keel_proto::ChatStatus;
use keel_theme::Tokens;

use super::super::{KeelWindow, MsgEntry};
use crate::{
    icons::Icon,
    markdown::ToolEntry,
    style::{KeelStyled, c, zpx},
    trace::TraceStep,
    turn::Step,
};

fn active_turn_tools<'a>(
    msg_order: &'a [String],
    messages: &'a HashMap<String, MsgEntry>,
    turn_start: usize,
    turn_active: bool,
) -> Vec<(&'a str, &'a ToolEntry)> {
    if !turn_active {
        return Vec::new();
    }
    let mut active = Vec::new();
    // The store is current-chat only and clears on a chat switch. The
    // boundary also advances on Done and hidden sends, even before status
    // changes; after reattachment the latest visible user is a fallback.
    for id in msg_order.get(turn_start..).unwrap_or_default().iter().rev() {
        let Some(entry) = messages.get(id) else {
            continue;
        };
        match entry.role.as_str() {
            "user" | "control" => break,
            "assistant" => {}
            _ => continue,
        }
        for step in entry.steps.iter().rev() {
            if let Step::Tools(tools) = step {
                active.extend(
                    tools
                        .iter()
                        .rev()
                        .filter(|tool| tool.is_live() && tool.ended_ms.is_none() && !tool.is_receipt())
                        .map(|tool| (id.as_str(), tool)),
                );
            }
        }
    }
    active.reverse();
    active
}

impl KeelWindow {
    pub(in crate::view) fn current_tool_title(&self) -> Option<String> {
        active_turn_tools(
            &self.msg_order,
            &self.messages,
            self.todo_state.turn_start,
            true,
        )
        .last()
        .map(|(_, tool)| TraceStep::from(*tool).title())
    }

    pub(in crate::view) fn render_design_chat_active_tools(&self, t: Tokens) -> Option<AnyElement> {
        let turn_active = self.dev_live
            || (self.client.is_some()
                && matches!(
                    self.active_status(),
                    Some(ChatStatus::Running | ChatStatus::AwaitingInput)
                ));
        let active = active_turn_tools(
            &self.msg_order,
            &self.messages,
            self.todo_state.turn_start,
            turn_active,
        );
        if active.is_empty() {
            return None;
        }
        let reduced = self.reduced();
        // Only animate one mark when several tools run in parallel.
        let mut animate = !reduced;
        let rows = active.into_iter().map(|(message, tool)| {
            let title = TraceStep::from(tool).title();
            let pending = tool.state == "pending";
            let icon = if pending {
                Icon::Terminal.el(zpx(13.)).text_color(c(t.text_muted)).into_any_element()
            } else {
                let moving = std::mem::take(&mut animate);
                crate::motion::panel_activity(
                    gpui::ElementId::Name(format!("design-active-tool-{message}-{}", tool.tool_id).into()),
                    c(t.info),
                    !moving,
                )
            };
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(zpx(8.))
                .child(
                    div()
                        .flex_none()
                        .size(zpx(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(c(t.text))
                        .child(title),
                )
                .when(pending, |d| {
                    d.child(div().flex_none().text_color(c(t.text_muted)).child("Pending"))
                })
        });
        Some(
            div()
                .id("design-chat-active-tools")
                .role(gpui::Role::Status)
                .aria_label("Active tools")
                .w_full()
                .min_h_0()
                .max_h(zpx(104.))
                .flex_shrink(1.)
                .overflow_y_scroll()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(zpx(16.))
                        .py(zpx(10.))
                        .flex()
                        .flex_col()
                        .gap(zpx(5.))
                        .t_small()
                        .children(rows),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::MessageBlockState;

    fn entry(id: &str, role: &str, tools: Vec<ToolEntry>) -> MsgEntry {
        MsgEntry {
            role: role.into(),
            bot_id: None,
            blocks: MessageBlockState::new(id.into()),
            steps: vec![Step::Tools(tools)],
            images: Vec::new(),
            design_refs: Vec::new(),
        }
    }

    fn tool(id: &str, state: &str) -> ToolEntry {
        ToolEntry {
            tool_id: id.into(),
            name: "read".into(),
            state: state.into(),
            ..ToolEntry::default()
        }
    }

    #[test]
    fn only_open_tool_calls_from_this_turn_are_shown() {
        let order = ["old", "user", "current", "next"].map(str::to_owned);
        let messages = HashMap::from([
            ("old".into(), entry("old", "assistant", vec![tool("stale", "running")])),
            ("user".into(), entry("user", "user", vec![])),
            ("current".into(), entry("current", "assistant", vec![
                tool("running", "running"),
                tool("done", "done"),
                tool("failed", "error"),
                tool("cancelled", "cancelled"),
                ToolEntry { ended_ms: Some(8), ..tool("finished", "running") },
                ToolEntry { name: keel_proto::RECEIPT_TOOL.into(), ..tool("receipt", "pending") },
            ])),
            ("next".into(), entry("next", "assistant", vec![
                tool("pending", "pending"),
                tool("in_progress", "in_progress"),
            ])),
        ]);
        let ids = |start, live| {
            active_turn_tools(&order, &messages, start, live)
                .into_iter()
                .map(|(_, tool)| tool.tool_id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0, true), ["running", "pending", "in_progress"]);
        assert_eq!(ids(3, true), ["pending", "in_progress"]);
        assert!(ids(4, true).is_empty(), "terminal / hidden-send boundary");
        assert!(ids(0, false).is_empty(), "idle, aborted or disconnected");
        assert!(active_turn_tools(&[], &messages, 0, true).is_empty(), "new chat");
    }
}
