use crate::view::tooltip::TooltipExt;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Instant;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, Context, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, ScrollHandle, StatefulInteractiveElement,
    Styled, Subscription, Window, div,
};
use keel_proto::rpc::QueuedSends;
use keel_proto::{
    AgentEvent, ChatStatus, RpcStreamItem, SubscribeEvent, UserCommand, UserInputAnswer,
    UserInputQuestion,
};
use serde_json::Value;
use uuid::Uuid;

use super::right_panel::RightTabKind;
use super::{InputEvent, KeelWindow, TextareaState};
use crate::icons::Icon;
use crate::markdown::MessageBlockState;
use crate::style::{KeelStyled, c, zpx};
use crate::transcript::{RowAction, RowContext};
use keel_theme::Tokens;

/// Live deltas can arrive before the mirror's indexed row. Placeholder rows
/// live above this index so they never collide with real message indexes
/// while the engine may still append rows.
const LIVE_PLACEHOLDER_BASE: usize = 1_000_000;

#[derive(Default)]
pub(super) struct Sidechats {
    panes: HashMap<String, Pane>,
    pending: HashMap<String, Vec<SubscribeEvent>>,
    opening: std::collections::HashSet<String>,
}

struct Pane {
    stream: Option<String>,
    subscribing: bool,
    composer: Entity<TextareaState>,
    answer: Entity<TextareaState>,
    _input: Subscription,
    messages: BTreeMap<usize, PaneMessage>,
    /// Folded row ids the user opened or closed, like the main chat's
    /// `expanded_tools`. Trace lines carry the state they chose: `{line}=1`
    /// / `{line}=0`; plain ids toggle.
    expanded: std::collections::HashSet<String>,
    /// Expanded state derived from `expanded`, handed to row rendering.
    open_lines: Rc<HashMap<String, bool>>,
    /// Fold animation identity per row, for glides on open/close.
    toggles: HashMap<String, crate::trace_view::ToggleStamp>,
    fold_gen: u64,
    /// Natural row heights while a fold glides.
    row_heights: Rc<std::cell::RefCell<HashMap<String, f32>>>,
    /// Live trace line wording for the loader and live turn summary.
    step_line: Option<super::StepLine>,
    live_tool_labels: LiveToolLabels,
    /// Each running tool's title, and the previous wording fading out.
    tool_lines: HashMap<String, super::StepLine>,
    /// Loader verb family and its start/identity for verb rotation.
    loader_verbs: &'static [&'static str],
    model_retries: super::model_retry::ModelRetries,
    loader_seed: (Instant, usize),
    activity_tail: crate::trace_view::ActivityTail,
    activity_turn: SideActivity,
    /// A live delta crossed a reasoning/tool boundary.
    step_break: bool,
    /// Sequence for placeholders created by live deltas.
    live_seq: usize,
    /// Running on the previous frame: starts the loader's clock on the edge.
    was_running: bool,
    scroll: ScrollHandle,
    queued: QueuedSends,
    question: Option<QuestionBatch>,
    submitting: bool,
    error: Option<String>,
}

struct PaneMessage {
    view: Value,
    blocks: MessageBlockState,
    /// The message's ordered steps, exactly as the main chat builds them.
    steps: Vec<crate::turn::Step>,
}

/// Tool events can lead the transcript mirror. Keep their labels visible until
/// the matching call finishes, even with several calls running in parallel.
#[derive(Default)]
struct LiveToolLabels(Vec<(String, String)>);

impl LiveToolLabels {
    fn observe(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::ToolStarted { tool_id, label, subagent: None, .. }
            | AgentEvent::ToolLabel { tool_id, label, subagent: None } => {
                let label = keel_proto::trim_progress_label(label);
                if !label.is_empty() {
                    self.0.retain(|(id, _)| id != tool_id);
                    self.0.push((tool_id.clone(), label.to_string()));
                }
            }
            AgentEvent::ToolFinished { tool_id, subagent: None, .. } => {
                self.0.retain(|(id, _)| id != tool_id);
            }
            AgentEvent::Done { .. } => self.0.clear(),
            _ => {}
        }
    }

    fn latest(&self) -> Option<&str> {
        self.0.last().map(|(_, label)| label.as_str())
    }
}

impl Pane {
    /// Derive the `{line}=1/0` map `trace_view` reads from the set of toggled
    /// row ids. Plain row ids are expanded when present.
    fn refresh_open_lines(&mut self) {
        let mut open: HashMap<String, bool> = self
            .expanded
            .iter()
            .filter_map(|id| match id.rsplit_once('=')? {
                (base, "1") => Some((base.to_string(), true)),
                (base, "0") => Some((base.to_string(), false)),
                _ => None,
            })
            .collect();
        for id in &self.expanded {
            if !id.contains('=') {
                open.insert(id.clone(), true);
            }
        }
        self.open_lines = Rc::new(open);
    }

    fn is_expanded(&self, row_id: &str) -> bool {
        self.expanded.contains(row_id)
    }

    /// Main chat's `toggle_row`, scoped to this pane.
    fn toggle_row(&mut self, row_id: &str, animate: bool) {
        let base = match row_id.rsplit_once('=') {
            Some((base, "0" | "1")) => {
                self.expanded.remove(&format!("{base}=0"));
                self.expanded.remove(&format!("{base}=1"));
                self.expanded.insert(row_id.to_string());
                base
            }
            _ => {
                if !self.expanded.remove(row_id) {
                    self.expanded.insert(row_id.to_string());
                }
                row_id
            }
        };
        self.refresh_open_lines();
        self.fold_gen += 1;
        self.toggles
            .retain(|_, stamp| stamp.at.elapsed() < std::time::Duration::from_secs(1));
        if animate {
            let open = self.open_lines.get(base).copied().unwrap_or(false);
            let stamp = crate::trace_view::ToggleStamp::new(
                self.fold_gen,
                Instant::now(),
                open,
                self.toggles.get(base),
            );
            self.toggles.insert(base.to_owned(), stamp);
        } else {
            self.toggles.remove(base);
        }
    }

    fn note_live_step(&mut self, label: &str, now: Instant) {
        let label = keel_proto::trim_progress_label(label);
        let previous = self
            .step_line
            .take()
            .or_else(|| Some(super::next_step_line(None, "Thinking", now)));
        self.step_line = Some(super::next_step_line(previous, label, now));
    }

    /// Every message's steps after a mirror/live change, merging the doc's
    /// ordered parts with the live steps already streamed.
    fn sync_steps(&mut self) {
        for message in self.messages.values_mut() {
            if message.view["role"] != "assistant" {
                continue;
            }
            let id = message.blocks.message_id.clone();
            let old = std::mem::take(&mut message.steps);
            message.steps = crate::turn::merge_doc(&id, old, crate::turn::doc_steps(&message.view));
        }
    }

    /// Re-read each tool's title for the live-label swap map.
    fn observe_tool_lines(&mut self, rows: &[crate::markdown::TranscriptBlock], now: Instant) {
        for row in rows {
            if let crate::markdown::TranscriptBlock::ToolGroup { tools, .. } = row {
                for tool in tools.iter().filter(|tool| !tool.is_receipt()) {
                    let title = crate::trace::TraceStep::from(tool).title();
                    let previous = self.tool_lines.remove(&tool.tool_id);
                    self.tool_lines.insert(
                        tool.tool_id.clone(),
                        super::next_step_line(previous, &title, now),
                    );
                }
            }
        }
    }

    /// The live line's widths, once per wording, so a swap glides between
    /// them instead of clipping. Mirrors `main_pane::measure_step_line`.
    fn measure_step_lines(&mut self, window: &mut Window) {
        let measure = |text: &str, weight: gpui::FontWeight, window: &mut Window| {
            let run = gpui::TextRun {
                len: text.len(),
                font: gpui::Font {
                    weight,
                    ..gpui::font(crate::style::SANS)
                },
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let size = crate::style::zpx(crate::trace_view::ACTIVITY_TITLE.size);
            f32::from(
                window
                    .text_system()
                    .shape_line(text.to_string().into(), size, &[run], None)
                    .width,
            )
        };
        for (line, weight) in self
            .step_line
            .iter_mut()
            .map(|line| (line, gpui::FontWeight::NORMAL))
            .chain(
                self.tool_lines
                    .values_mut()
                    .map(|line| (line, gpui::FontWeight::MEDIUM)),
            )
        {
            let shown_w = *line
                .shown_w
                .get_or_insert_with(|| measure(&line.shown, weight, window));
            if let Some(swap) = line.from.as_mut() {
                if swap.from_w.is_none() {
                    swap.from_w = Some(measure(&swap.from, weight, window));
                }
                swap.to_w = Some(shown_w);
            }
        }
    }

    fn message_by_id_mut(&mut self, id: &str) -> Option<&mut PaneMessage> {
        self.messages
            .values_mut()
            .find(|message| message.blocks.message_id == id)
    }

    /// A live delta can arrive just before the mirror's message row. Keep it
    /// in a placeholder at the end; the mirror reconciles it by message id.
    fn ensure_live_message(&mut self, id: &str) -> &mut PaneMessage {
        if !self
            .messages
            .values()
            .any(|message| message.blocks.message_id == id)
        {
            self.live_seq += 1;
            let index = LIVE_PLACEHOLDER_BASE + self.live_seq;
            self.messages.insert(
                index,
                PaneMessage {
                    view: serde_json::json!({
                        "id": id,
                        "role": "assistant",
                        "parts": [],
                    }),
                    blocks: MessageBlockState::new(id.to_owned()),
                    steps: Vec::new(),
                },
            );
        }
        self.message_by_id_mut(id).unwrap()
    }

    /// Main chat's `publish_rows` for one sidechat: consecutive assistant
    /// messages form one turn; their steps interleave in stream order and fold
    /// behind the live/settled `TurnSummary` line.
    fn prepare_rows(&mut self, running: bool) -> PreparedRows {
        // Live text is parsed here, not on the token event, so a burst of
        // deltas becomes one parse. Settled text is already parsed.
        for message in self.messages.values_mut() {
            for step in &mut message.steps {
                if let crate::turn::Step::Text(state) = step
                    && state.needs_parse()
                {
                    state.reparse_tail();
                }
            }
        }
        let mut out = PreparedRows::default();
        let indices: Vec<usize> = self.messages.keys().copied().collect();
        let mut pos = 0;
        while pos < indices.len() {
            let index = indices[pos];
            let Some(message) = self.messages.get(&index) else {
                pos += 1;
                continue;
            };
            let role = message.view["role"].as_str().unwrap_or("assistant");
            if role != "assistant" {
                let mut blocks = message.blocks.all_blocks();
                if role == "user" && !blocks.is_empty() {
                    blocks = vec![crate::markdown::TranscriptBlock::UserMessage {
                        id: format!("{}#bubble", message.blocks.message_id),
                        text: message.blocks.full_text.clone(),
                        blocks,
                    }];
                }
                out.entries.push((
                    index,
                    message.blocks.message_id.clone(),
                    role.to_string(),
                    blocks,
                ));
                pos += 1;
                continue;
            }
            // The whole run of consecutive assistant messages is one turn.
            let start = pos;
            while pos + 1 < indices.len() {
                let next = indices[pos + 1];
                let Some(next_message) = self.messages.get(&next) else {
                    break;
                };
                if next_message.view["role"] != "assistant" {
                    break;
                }
                pos += 1;
            }
            let end = pos;
            let head_index = indices[start];
            let head_id = self.messages[&head_index].blocks.message_id.clone();
            let last_turn = end + 1 == indices.len();
            let streaming = running && last_turn;
            let mut rows: Vec<crate::markdown::TranscriptBlock> = Vec::new();
            let expanded = |row_id: &str| self.is_expanded(row_id);
            let mut turn_runs: Vec<&(String, crate::runnable::Run)> = Vec::new();
            for index in &indices[start..=end] {
                let Some(message) = self.messages.get(index) else {
                    continue;
                };
                turn_runs.extend(
                    message
                        .steps
                        .iter()
                        .filter_map(|step| match step {
                            crate::turn::Step::Commands(items) => Some(items.iter()),
                            _ => None,
                        })
                        .flatten(),
                );
                crate::turn::push_rows(
                    &message.blocks.message_id,
                    &message.steps,
                    &expanded,
                    &mut rows,
                );
            }
            crate::turn::attach_runs(&turn_runs, &mut rows);
            if !streaming {
                super::settle_stale_live_rows(&mut rows, !running);
            }
            let now = Instant::now();
            self.observe_tool_lines(&rows, now);
            let summary_id = format!("{head_id}#worked");
            let open = self.is_expanded(&summary_id);
            if let Some(mut summary) = super::worked_summary(&rows, summary_id, open, streaming) {
                if streaming
                    && let crate::markdown::TranscriptBlock::TurnSummary {
                        live: true, label, ..
                    } = &mut summary
                {
                    if let Some(generated) = self
                        .model_retries
                        .label()
                        .or_else(|| self.live_tool_labels.latest())
                    {
                        *label = generated.to_string();
                    }
                    let cleaned = keel_proto::trim_progress_label(label).to_string();
                    self.note_live_step(&cleaned, now);
                }
                rows = super::fold_turn_rows(rows, summary, open, streaming);
                if open {
                    super::group_trace_notes(&mut rows, &head_id, &self.expanded);
                }
            } else if streaming && super::opening_is_provisional(&rows) {
                rows.retain(|row| !super::is_trace_text(row));
            }
            if streaming {
                out.trace_status = rows.iter().any(|row| {
                    matches!(
                        row,
                        crate::markdown::TranscriptBlock::TurnSummary { live: true, .. }
                    )
                });
                out.visible_reply = rows.iter().any(super::is_trace_text);
            }
            out.entries
                .push((head_index, head_id, "assistant".to_string(), rows));
            pos += 1;
        }
        // The mirror may have replaced a live placeholder with its indexed row
        // while an old row for the same message is still around in this pass.
        let mut seen = std::collections::HashSet::new();
        out.entries.retain(|(_, id, _, _)| seen.insert(id.clone()));
        let now = Instant::now();
        out.step_from = self.step_line.as_ref().and_then(|line| line.from.clone());
        out.tool_from = self
            .tool_lines
            .iter()
            .filter_map(|(id, line)| {
                line.from
                    .clone()
                    .filter(|swap| swap.running(now))
                    .map(|swap| (id.clone(), swap))
            })
            .collect();
        out
    }

    /// Mirror the main chat's live event handling so the sidechat's loader,
    /// live status line, and tool labels track the same things.
    fn apply_live(&mut self, event: AgentEvent) {
        self.live_tool_labels.observe(&event);
        match event {
            AgentEvent::Text {
                message_id, delta, ..
            } => {
                self.loader_verbs = super::main_pane::WRITING_VERBS;
                let new_step = std::mem::take(&mut self.step_break);
                let message = self.ensure_live_message(&message_id);
                message.blocks.full_text.push_str(&delta);
                crate::turn::push_text(&mut message.steps, &message_id, &delta, new_step);
            }
            AgentEvent::Reasoning {
                message_id, delta, ..
            } => {
                self.loader_verbs = super::main_pane::THINKING_VERBS;
                let new_step = std::mem::take(&mut self.step_break);
                let message = self.ensure_live_message(&message_id);
                crate::turn::push_reasoning(&mut message.steps, &delta, new_step);
            }
            AgentEvent::ToolStarted {
                name,
                kind,
                subagent,
                label,
                ..
            } => {
                self.step_break = true;
                if subagent.is_none() {
                    let cleaned = keel_proto::trim_progress_label(&label);
                    if !cleaned.is_empty() {
                        self.note_live_step(cleaned, Instant::now());
                    }
                    self.loader_verbs =
                        super::main_pane::tool_verbs(&name, kind.as_deref().unwrap_or_default());
                }
            }
            AgentEvent::ToolLabel {
                tool_id,
                label,
                subagent,
            } => {
                if subagent.is_none() {
                    let cleaned = keel_proto::trim_progress_label(&label);
                    if !cleaned.is_empty() {
                        self.note_live_step(cleaned, Instant::now());
                        for message in self.messages.values_mut() {
                            for step in &mut message.steps {
                                if let crate::turn::Step::Tools(tools) = step {
                                    for tool in tools {
                                        if tool.tool_id == tool_id {
                                            tool.label = cleaned.to_string();
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            AgentEvent::Question {
                id,
                questions,
                subagent: None,
            } if !questions.is_empty() => {
                self.question = Some(QuestionBatch {
                    id,
                    questions,
                    answers: Vec::new(),
                    selected: Vec::new(),
                });
            }
            AgentEvent::Done { .. } => self.question = None,
            _ => {}
        }
    }
}

#[derive(Default)]
struct SideActivity {
    owner: String,
    was_live: bool,
    live_label: Option<(String, String)>,
    reply_seen: bool,
    marks: Vec<(String, crate::transcript::ActivityPaint)>,
}

impl SideActivity {
    fn update(
        &mut self,
        owner: &str,
        blocks: &[crate::markdown::TranscriptBlock],
        live: bool,
        at: Instant,
        reduced: bool,
    ) {
        use crate::{markdown::TranscriptBlock, transcript::ActivityPaint};
        if self.owner != owner {
            *self = Self { owner: owner.to_owned(), ..Self::default() };
        }
        self.marks.retain(|(_, mark)| mark.fraction(at, reduced).is_some());
        let header = blocks.iter().find_map(|block| match block {
            TranscriptBlock::TurnSummary { id, label, live: true, .. } => Some((id.clone(), label.clone())),
            _ => None,
        });
        if let Some((id, _)) = &header
            && self.live_label.is_none()
            && !reduced
        {
            self.marks.push((id.clone(), ActivityPaint::Entered(at)));
        }
        if let Some((id, label)) = &self.live_label
            && header.is_none() && !reduced
            && blocks.iter().any(|block| {
                block.id() == id && matches!(block, TranscriptBlock::TurnSummary { live: false, .. })
            })
        {
            self.marks.retain(|(row, _)| row != id);
            self.marks.push((id.clone(), ActivityPaint::Settling { label: label.clone(), at }));
        }
        if !self.reply_seen {
            let reply = blocks.iter().filter(|block| super::is_trace_text(block)).collect::<Vec<_>>();
            if !reply.is_empty() {
                if !reduced && (live || self.was_live) {
                    self.marks.extend(reply.into_iter().map(|block| (block.id().to_owned(), ActivityPaint::Reply(at))));
                }
                self.reply_seen = true;
            }
        }
        self.live_label = header;
        self.was_live = live;
    }
}

#[derive(Default)]
struct PreparedRows {
    /// `(message index, message id, role, rows)`, in transcript order.
    entries: Vec<(usize, String, String, Vec<crate::markdown::TranscriptBlock>)>,
    /// A live `TurnSummary` is already the status line, so the loader hides.
    trace_status: bool,
    /// A real (not provisional) answer replaces the fallback loader.
    visible_reply: bool,
    step_from: Option<crate::trace_view::StepSwap>,
    tool_from: HashMap<String, crate::trace_view::StepSwap>,
}

struct QuestionBatch {
    id: String,
    questions: Vec<UserInputQuestion>,
    answers: Vec<UserInputAnswer>,
    selected: Vec<String>,
}

impl Pane {
    fn apply(&mut self, event: SubscribeEvent) {
        match event {
            SubscribeEvent::MirrorDiff { path, view, .. } if path == "queued_sends" => {
                self.queued = serde_json::from_value(view).unwrap_or_default();
            }
            SubscribeEvent::MirrorDiff { path, view, .. } => {
                if let Some(index) = path
                    .strip_prefix("messages.")
                    .and_then(|index| index.parse::<usize>().ok())
                {
                    let follow = self.scroll.max_offset().y + self.scroll.offset().y <= zpx(48.);
                    let mut previous = self.messages.remove(&index);
                    let prior_view = previous.as_ref().map(|message| message.view.clone());
                    if let Some(next) = crate::turn::apply_message_frame(prior_view, &view) {
                        if let Some(id) = next["id"].as_str() {
                            let mut carried_steps = previous
                                .as_mut()
                                .filter(|message| message.blocks.message_id == id)
                                .map(|message| std::mem::take(&mut message.steps))
                                .unwrap_or_default();
                            let mut blocks = previous
                                .filter(|message| message.blocks.message_id == id)
                                .map_or_else(
                                    || MessageBlockState::new(id.to_owned()),
                                    |message| message.blocks,
                                );
                            blocks.set_text(&crate::turn::view_text(&next).unwrap_or_default());
                            if blocks.needs_parse() {
                                blocks.reparse_tail();
                            }
                            // A live delta may have created a placeholder
                            // before the mirror's indexed row arrived. Fold
                            // its steps into this row and drop the duplicate.
                            let mut live_steps = std::mem::take(&mut carried_steps);
                            let stale: Vec<usize> = self
                                .messages
                                .iter()
                                .filter(|(other_index, message)| {
                                    **other_index != index && message.blocks.message_id == id
                                })
                                .map(|(other_index, _)| *other_index)
                                .collect();
                            for stale in stale {
                                if let Some(mut old) = self.messages.remove(&stale) {
                                    live_steps.append(&mut old.steps);
                                    if blocks.message_id == old.blocks.message_id
                                        && old.blocks.full_text.len() > blocks.full_text.len()
                                    {
                                        blocks = old.blocks;
                                    }
                                }
                            }
                            self.messages.insert(
                                index,
                                PaneMessage {
                                    view: next,
                                    blocks,
                                    steps: live_steps,
                                },
                            );
                            self.sync_steps();
                        }
                    } else if let Some(previous) = previous {
                        self.messages.insert(index, previous);
                    }
                    if follow {
                        self.scroll.scroll_to_bottom();
                    }
                }
            }
            SubscribeEvent::Live { agent_event } => self.apply_live(agent_event),
            SubscribeEvent::ModelRetry { run_id, retry } => {
                let before = self.model_retries.label();
                self.model_retries.set(run_id, retry.is_some());
                if self.model_retries.label() != before {
                    self.note_live_step(
                        self.model_retries.label().unwrap_or("Thinking"),
                        Instant::now(),
                    );
                }
            }
            SubscribeEvent::StreamClosed { reason } => {
                self.stream = None;
                self.model_retries.clear();
                self.live_tool_labels = LiveToolLabels::default();
                self.error = Some(reason);
            }
            _ => {}
        }
    }
}

impl KeelWindow {
    pub(super) fn sidechat_parent(&self, id: &str) -> Option<&str> {
        self.state
            .chats
            .get(id)
            .filter(|chat| !chat.tombstoned)?
            .sidechat_source
            .as_ref()
            .map(|source| source.parent_chat_id.as_str())
    }

    pub(super) fn route_sidechat_stream(
        &mut self,
        item: &RpcStreamItem,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(pane) = self
            .sidechats
            .panes
            .values_mut()
            .find(|pane| pane.stream.as_deref() == Some(&item.stream))
        {
            pane.apply(item.event.clone());
            cx.notify();
            return true;
        }
        if self.chat_stream.as_deref() != Some(&item.stream)
            && self.sidechats.panes.values().any(|pane| pane.subscribing)
            && matches!(
                &item.event,
                SubscribeEvent::MirrorDiff {
                    doc: keel_proto::DocKind::Session,
                    ..
                } | SubscribeEvent::Live { .. }
                    | SubscribeEvent::ModelRetry { .. }
            )
        {
            self.sidechats
                .pending
                .entry(item.stream.clone())
                .or_default()
                .push(item.event.clone());
        }
        false
    }

    pub(super) fn sync_sidechat_status(&mut self, id: &str, _cx: &mut Context<Self>) {
        if self.state.chats.get(id).is_some_and(|chat| chat.tombstoned) {
            if self.sidechats.panes.remove(id).is_some() {
                self.normalize_right_tabs();
            }
            return;
        }
        if let Some(pane) = self.sidechats.panes.get_mut(id)
            && self
                .state
                .chats
                .get(id)
                .is_some_and(|chat| matches!(chat.status, ChatStatus::Idle | ChatStatus::Aborted))
        {
            pane.question = None;
            pane.model_retries.clear();
            pane.live_tool_labels = LiveToolLabels::default();
        }
    }

    pub(super) fn sidechat_launcher_parent(&self) -> Option<&str> {
        let parent = self.current_chat.as_deref()?;
        let chat = self.state.chats.get(parent)?;
        (!chat.tombstoned && chat.sidechat_source.is_none() && self.active_bot().is_none())
            .then_some(parent)
    }

    pub(super) fn launch_sidechat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(parent), Some(client)) = (
            self.sidechat_launcher_parent().map(str::to_owned),
            self.client.clone(),
        ) else {
            return;
        };
        if !self.sidechats.opening.insert(parent.clone()) {
            return;
        }
        let nav_seq = self.right_panel.nav_seq;
        cx.spawn_in(window, async move |this, cx| {
            let result = client.open_sidechat(&parent).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.sidechats.opening.remove(&parent);
                match result {
                    Ok(created) => {
                        let id = created.chat_id;
                        let chat = this.state.chats.entry(id.clone()).or_insert_with(|| {
                            let now = super::AppState::now_ms();
                            super::ChatItem::test(&id, "", "Sidechat", ChatStatus::Idle, now, now)
                        });
                        chat.sidechat_source = Some(created.source);
                        if this.current_chat.as_deref() == Some(parent.as_str())
                            && this.right_panel.open
                            && this.right_panel.nav_seq == nav_seq
                            && matches!(
                                this.right_panel_active_kind(),
                                Some(RightTabKind::Launcher)
                            )
                        {
                            this.open_sidechat(id, window, cx);
                        }
                    }
                    Err(error) => this.report("Couldn't open sidechat", error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_sidechat(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if !self.sidechats.panes.contains_key(&id) {
            let draft = self.state.draft(&id);
            let composer = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 5)
                    .submit_on_enter(true)
                    .placeholder("Ask a follow-up…")
            });
            composer.update(cx, |state, cx| state.set_value(draft, window, cx));
            let answer = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 4)
                    .placeholder("Your answer")
            });
            let target = id.clone();
            let input = cx.subscribe_in(
                &composer,
                window,
                move |this, editor, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.state.set_draft(&target, &editor.read(cx).value());
                        cx.notify();
                    }
                    InputEvent::PressEnter { shift: false, .. } => {
                        this.sidechat_send(&target, window, cx)
                    }
                    _ => {}
                },
            );
            self.sidechats.panes.insert(
                id.clone(),
                Pane {
                    stream: None,
                    subscribing: false,
                    composer,
                    answer,
                    _input: input,
                    messages: BTreeMap::new(),
                    expanded: Default::default(),
                    open_lines: Default::default(),
                    toggles: Default::default(),
                    fold_gen: 0,
                    row_heights: Default::default(),
                    step_line: None,
                    live_tool_labels: LiveToolLabels::default(),
                    tool_lines: Default::default(),
                    activity_tail: Default::default(),
                    activity_turn: Default::default(),
                    loader_verbs: super::main_pane::THINKING_VERBS,
                    model_retries: Default::default(),
                    loader_seed: (Instant::now(), Uuid::new_v4().as_u128() as usize),
                    step_break: false,
                    live_seq: 0,
                    was_running: false,
                    scroll: ScrollHandle::new(),
                    queued: Default::default(),
                    question: None,
                    submitting: false,
                    error: None,
                },
            );
        }
        let running = self.sidechat_running(&id);
        let pane = self.sidechats.panes.get_mut(&id).unwrap();
        if running && pane.step_line.is_none() {
            // Opening an already-running sidechat: start the loader clock.
            Self::start_pane_loader(pane);
        }
        if pane.stream.is_none() && !pane.subscribing {
            pane.subscribing = true;
            pane.error = None;
            let target = id.clone();
            cx.spawn(async move |this, cx| {
                let result = client.subscribe_chat(&target).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(pane) = this.sidechats.panes.get_mut(&target) {
                        pane.subscribing = false;
                        match result {
                            Ok(stream) => {
                                pane.messages.clear();
                                let events =
                                    this.sidechats.pending.remove(&stream).unwrap_or_default();
                                pane.stream = Some(stream);
                                for event in events {
                                    pane.apply(event);
                                }
                            }
                            Err(error) => pane.error = Some(error),
                        }
                    }
                    if !this.sidechats.panes.values().any(|pane| pane.subscribing) {
                        this.sidechats.pending.clear();
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        self.open_right_tab(RightTabKind::Sidechat(id), window, cx);
    }

    pub(super) fn focus_sidechat(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.unread.mark_read(id) {
            self.refresh_dock_badge();
        }
        if let Some(pane) = self.sidechats.panes.get(id) {
            let input = if pane.question.is_some() {
                &pane.answer
            } else {
                &pane.composer
            };
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    fn start_pane_loader(pane: &mut Pane) {
        let now = Instant::now();
        pane.loader_seed = (now, Uuid::new_v4().as_u128() as usize);
        pane.loader_verbs = &["Thinking"];
        pane.step_line = Some(super::next_step_line(None, "Thinking", now));
    }

    fn sidechat_send(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.sidechats.panes.get(id) else {
            return;
        };
        if pane.submitting || pane.stream.is_none() || pane.question.is_some() {
            return;
        }
        let text = pane.composer.read(cx).value().to_string();
        if text.trim().is_empty() {
            if self.sidechat_running(id) {
                self.sidechat_stop(id, window, cx);
            }
            return;
        }
        let running = self.sidechat_running(id);
        self.sidechat_command(
            id,
            UserCommand::Send {
                command_id: Uuid::new_v4(),
                message_id: Uuid::new_v4().to_string(),
                text: text.clone(),
                attachments: Vec::new(),
                shown: true,
                target_bot: None,
                design_refs: Vec::new(),
            },
            Some(text),
            window,
            cx,
        );
        if !running && let Some(pane) = self.sidechats.panes.get_mut(id) {
            Self::start_pane_loader(pane);
            cx.notify();
        }
    }

    fn sidechat_stop(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sidechat_command(
            id,
            UserCommand::Interrupt {
                command_id: Uuid::new_v4(),
            },
            None,
            window,
            cx,
        );
    }

    fn sidechat_running(&self, id: &str) -> bool {
        self.state.chats.get(id).is_some_and(|chat| {
            matches!(chat.status, ChatStatus::Running | ChatStatus::AwaitingInput)
        })
    }

    fn sidechat_command(
        &mut self,
        id: &str,
        command: UserCommand,
        clear: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(client), Some(pane)) = (self.client.clone(), self.sidechats.panes.get_mut(id))
        else {
            return;
        };
        if pane.submitting || pane.stream.is_none() {
            return;
        }
        pane.submitting = true;
        pane.error = None;
        let id = id.to_string();
        let answered = match &command {
            UserCommand::Answer { question_id, .. } => Some(question_id.clone()),
            UserCommand::Interrupt { .. } => pane.question.as_ref().map(|q| q.id.clone()),
            _ => None,
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = client.queue_command(&id, command).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(pane) = this.sidechats.panes.get_mut(&id) else {
                    return;
                };
                pane.submitting = false;
                match result {
                    Ok(status) if matches!(status.as_str(), "processed" | "queued") => {
                        if pane
                            .question
                            .as_ref()
                            .is_some_and(|q| Some(&q.id) == answered.as_ref())
                        {
                            pane.question = None;
                        }
                        if clear
                            .as_deref()
                            .is_some_and(|text| pane.composer.read(cx).value() == text)
                        {
                            pane.composer
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.state.set_draft(&id, "");
                            pane.scroll.scroll_to_bottom();
                        }
                    }
                    Ok(status) => pane.error = Some(format!("Command not accepted ({status})")),
                    Err(error) => pane.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sidechat_answer(
        &mut self,
        id: &str,
        selected: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.sidechats.panes.get_mut(id) else {
            return;
        };
        if pane.submitting {
            return;
        }
        let Some(batch) = &mut pane.question else {
            return;
        };
        let Some(question) = batch.questions.get(batch.answers.len()) else {
            return;
        };
        let value = selected.unwrap_or_else(|| {
            if !batch.selected.is_empty() {
                batch.selected.join("\n")
            } else {
                pane.answer.read(cx).value().trim().to_string()
            }
        });
        if value.is_empty() && question.required {
            return;
        }
        batch.answers.push(UserInputAnswer {
            question_id: question.id.clone(),
            kind: question.kind,
            value,
        });
        batch.selected.clear();
        pane.answer
            .update(cx, |input, cx| input.set_value("", window, cx));
        if batch.answers.len() == batch.questions.len() {
            let command = UserCommand::Answer {
                command_id: Uuid::new_v4(),
                question_id: batch.id.clone(),
                answers: std::mem::take(&mut batch.answers),
            };
            self.sidechat_command(id, command, None, window, cx);
        }
        cx.notify();
    }

    pub(super) fn render_sidechat(
        &mut self,
        id: &str,
        width: f32,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(pane) = self.sidechats.panes.get(id) else {
            return div().into_any_element();
        };
        let target = id.to_string();
        let stop_id = target.clone();
        let running = self.sidechat_running(id);
        let has_draft = !pane.composer.read(cx).value().trim().is_empty();
        let stopping = running && !has_draft;
        let can_submit = pane.stream.is_some() && !pane.submitting && (has_draft || stopping);
        let label = if stopping {
            "Stop"
        } else if running {
            "Queue message"
        } else {
            "Send"
        };
        let (disc, ink, opacity) = super::composer_view::send_look(can_submit, t);
        let send = div()
            .id("send-sidechat")
            .size(zpx(30.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(disc)
            .text_color(ink)
            .opacity(opacity)
            .child(if stopping {
                Icon::Stop.el(zpx(10.))
            } else {
                Icon::Send.el(zpx(15.))
            })
            .keel_tooltip(move |_, cx| cx.new(|_| super::Tip::new(label, t)).into())
            .when(can_submit, |el| {
                el.hover(|d| d.opacity(0.85))
                    .active(|d| d.opacity(crate::style::PRESS_OPACITY))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.sidechat_send(&target, window, cx);
                    }))
            });
        let question = pane.question.as_ref().and_then(|batch| {
            let question = batch.questions.get(batch.answers.len())?;
            let answer_id = id.to_string();
            let text_answer = question.options.is_empty() || question.other;
            let title = if question.is_permission() {
                "Permission required"
            } else {
                "Input required"
            };
            let animation_id =
                gpui::ElementId::Name(format!("sidechat-question-{id}-{}", batch.id).into());
            let card = div()
                .id("sidechat-question")
                .max_h(zpx(244.))
                .overflow_y_scroll()
                .rounded(crate::style::r_lg())
                .bg(c(t.surface))
                .border_1()
                .border_color(c(t.border))
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .t_caption()
                        .text_color(c(t.text_muted))
                        .child(Icon::Dialog.el(zpx(14.)))
                        .child(title),
                )
                .child(
                    div()
                        .t_small()
                        .font_weight(FontWeight::MEDIUM)
                        .child(question.prompt.clone()),
                )
                .children(question.tool.as_ref().map(|tool| {
                    div()
                        .t_caption()
                        .text_color(c(t.text_muted))
                        .bg(c(t.code))
                        .rounded(crate::style::r_md())
                        .p_2()
                        .child(format!(
                            "{} {}",
                            tool.name,
                            tool.args
                                .iter()
                                .map(|(key, value)| format!("{key}: {value}"))
                                .collect::<Vec<_>>()
                                .join(" · ")
                        ))
                }))
                .children(question.options.iter().map(|option| {
                    let id = id.to_string();
                    let option_id = option.id.clone();
                    let multi = question.multi;
                    let label = if batch.selected.contains(&option.id) {
                        format!("Selected: {}", option.label)
                    } else {
                        option.label.clone()
                    };
                    control(format!("option-{option_id}"), t)
                        .justify_between()
                        .bg(c(t.selected))
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .py_1()
                                .child(label)
                                .children(option.detail.as_ref().map(|detail| {
                                    div()
                                        .t_caption()
                                        .text_color(c(t.text_muted))
                                        .child(detail.clone())
                                })),
                        )
                        .when(option.role.is_allow(), |el| {
                            el.child(Icon::Check.el(zpx(13.)))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if multi {
                                if let Some(batch) = this
                                    .sidechats
                                    .panes
                                    .get_mut(&id)
                                    .and_then(|p| p.question.as_mut())
                                {
                                    if batch.selected.contains(&option_id) {
                                        batch.selected.retain(|v| v != &option_id);
                                    } else {
                                        batch.selected.push(option_id.clone());
                                    }
                                    cx.notify();
                                }
                            } else {
                                this.sidechat_answer(&id, Some(option_id.clone()), window, cx);
                            }
                        }))
                }))
                .when(text_answer, |d| d.child(pane.answer.clone()))
                .when(text_answer || question.multi, |d| {
                    d.child(
                        control("sidechat-answer", t)
                            .bg(c(t.selected))
                            .child("Submit answer")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.sidechat_answer(&answer_id, None, window, cx)
                            })),
                    )
                })
                .child(
                    control("stop-sidechat", t)
                        .self_end()
                        .child(Icon::Stop.el(zpx(12.)))
                        .child("Stop")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.sidechat_stop(&stop_id, window, cx);
                        })),
                );
            // A short paint-only entrance marks the handoff to the user. Do not
            // animate the drawer, composer, queue, or streaming text again.
            Some(if self.reduced() {
                card.into_any_element()
            } else {
                card.with_animation(
                    animation_id,
                    Animation::new(crate::motion::FAST).with_easing(crate::motion::ease_out),
                    |card, progress| card.opacity(0.65 + 0.35 * progress),
                )
                .into_any_element()
            })
        });
        let input = if let Some(question) = question {
            question
        } else {
            use super::composer_view::{
                composer_frame, docked_composer_body, effort_label, permission_icon,
                permission_label,
            };
            let settings = self
                .state
                .chats
                .get(id)
                .filter(|chat| !chat.model.is_empty())
                .map(|chat| {
                    let mode = keel_proto::PermissionMode::parse(&chat.permission);
                    let model = self
                        .model_name(&chat.harness, &chat.model)
                        .unwrap_or_else(|| crate::model_menu::format_name(&chat.model));
                    let provider = self.model_provider(&chat.harness, &chat.model, &model);
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .t_small()
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_1p5()
                                .text_color(c(t.text_muted))
                                .child(permission_icon(mode).el(zpx(13.)))
                                .child(permission_label(mode)),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_color(c(t.text))
                                .children(provider.map(|name| {
                                    div()
                                        .flex_none()
                                        .text_color(c(t.text_muted))
                                        .child(format!("{name} /"))
                                }))
                                .child(div().min_w_0().truncate().child(model)),
                        )
                        .when(!chat.reasoning.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px_1p5()
                                    .text_color(c(t.text_muted))
                                    .child(effort_label(&chat.reasoning)),
                            )
                        })
                });
            let controls = div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .when(settings.is_none(), |d| d.child(div().flex_1()))
                .children(settings)
                .child(send);
            composer_frame(div().id("sidechat-composer").w_full(), t)
                .child(docked_composer_body(
                    t,
                    std::iter::empty(),
                    div()
                        .w_full()
                        .min_w_0()
                        .t_reading()
                        .child(pane.composer.clone()),
                    controls,
                ))
                .into_any_element()
        };
        let system_dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let reduced = self.reduced();
        let column =
            (width / crate::style::zoom() - 32.).clamp(1., crate::transcript::prose_max_w());
        let weak = cx.entity().downgrade();
        let pane_id = id.to_owned();
        let clock_epoch = self.clock_epoch;
        let pane = self.sidechats.panes.get_mut(id).unwrap();
        if running && !pane.was_running {
            pane.loader_seed = (Instant::now(), Uuid::new_v4().as_u128() as usize);
            if pane.live_tool_labels.latest().is_none() && pane.model_retries.label().is_none() {
                pane.loader_verbs = super::main_pane::THINKING_VERBS;
                pane.step_line = Some(super::next_step_line(None, "Thinking", Instant::now()));
            }
        }
        pane.was_running = running;
        let mut prepared = pane.prepare_rows(running);
        pane.measure_step_lines(window);
        let trace_status = prepared.trace_status;
        let any_step_line = pane.step_line.is_some();
        let tool_lines_running = prepared
            .tool_from
            .values()
            .any(|swap| swap.running(Instant::now()));
        let loader_seed = pane.loader_seed;
        let loader_verbs = pane.model_retries.verbs(pane.loader_verbs);
        let loader_label = pane.live_tool_labels.latest();
        let open_lines = pane.open_lines.clone();
        let toggles = Rc::new(pane.toggles.clone());
        let row_heights = pane.row_heights.clone();
        let pane_scroll = pane.scroll.clone();
        let pane_subscribing = pane.subscribing;
        let pane_queued = pane.queued.clone();
        let pane_error = pane.error.clone();
        let pane_question = pane.question.is_some();
        let messages_empty = pane.messages.is_empty();
        let messages_text_empty = pane
            .messages
            .values()
            .all(|message| message.blocks.full_text.trim().is_empty());
        // Re-read swaps now that widths are measured.
        let now = Instant::now();
        prepared.step_from = pane.step_line.as_ref().and_then(|line| line.from.clone());
        prepared.tool_from = pane
            .tool_lines
            .iter()
            .filter_map(|(id, line)| {
                line.from
                    .clone()
                    .filter(|swap| swap.running(now))
                    .map(|swap| (id.clone(), swap))
            })
            .collect();
        let handle = window.window_handle();
        let rc = RowContext {
            tokens: t,
            syntax: keel_theme::resolve_syntax_theme(self.state.ui_settings.theme, system_dark),
            reduced,
            diagram_menu: None,
            diagram_menu_exit: None,
            diagram_menu_ix: 0,
            diagram_menu_keyboard: false,
            toggles,
            copied: None,
            copied_at: None,
            on_action: Rc::new(move |action, cx| {
                let animate = matches!(action, RowAction::Toggle { .. });
                match action {
                    RowAction::OpenDesignFrame { frame } => {
                        Self::defer_open_design_frame(weak.clone(), handle, frame, cx);
                    }
                    RowAction::HoverDesignFrame { frame } => {
                        let _ = weak.update(cx, |view, cx| {
                            view.set_design_hover_highlight(frame.as_ref(), cx);
                        });
                    }
                    RowAction::OpenUrl { url } => cx.open_url(&url),
                    RowAction::Copy { content, .. } => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(content))
                    }
                    RowAction::Toggle { row_id } | RowAction::ToggleInstant { row_id } => {
                        let _ = weak.update(cx, |this, cx| {
                            if let Some(pane) = this.sidechats.panes.get_mut(&pane_id) {
                                pane.toggle_row(&row_id, animate);
                                this.kick_motion(cx);
                                cx.notify();
                            }
                        });
                    }
                    _ => {}
                }
            }),
            order: 0,
            choice_turn: None,
            merges: Default::default(),
            mr_fetches: Default::default(),
            armed_runs: Default::default(),
            run_at: running.then_some(loader_seed.0),
            step_from: prepared.step_from.clone(),
            tool_from: Rc::new(prepared.tool_from.clone()),
            muted: false,
            now: Instant::now(),
            now_ms: super::AppState::now_ms(),
            clock_epoch: self.clock_epoch,
            viewport_h: f32::from(window.viewport_size().height),
            open_lines,
            row_heights,
            prose_max_w: column,
            column_w: column,
            bubble_max_w: Some(column * crate::transcript::BUBBLE_MAX_FRAC),
            probe: None,
            plan_running: running,
            plan_cards: Default::default(),
            subagent_info: Default::default(),
            bubble_menu: false,
            bot_theme: None,
            dm_gutter: None,
            bot_messages: Default::default(),
            mention_bots: Default::default(),
            bot_avatars: Default::default(),
            plain_thinking: false,
        };
        // The loader sits under the newest row, exactly like main chat, and
        // yields to a live TurnSummary already acting as the status line.
        let show_loader =
            running && pane.question.is_none() && !trace_status && !prepared.visible_reply;
        let animate = !reduced
            && (show_loader
                || pane
                    .toggles
                    .values()
                    .any(|stamp| stamp.at.elapsed() < crate::trace_view::TRACE_OPEN)
                || tool_lines_running
                || (trace_status && any_step_line)
                || self.motion_ticker.is_some());
        let loader = show_loader.then(|| super::main_pane::InlineLoader {
            tokens: t,
            verbs: loader_verbs,
            since: loader_seed.0,
            seed: loader_seed.1,
            reduced,
            look: None,
            bot: None,
            extra_bots: Vec::new(),
        });
        let ordinary_exit = pane.activity_tail.update(
            loader.as_ref().map(|loader| loader.current_verb(loader_label)),
            Instant::now(),
            reduced,
            trace_status || pane_question || prepared.visible_reply,
            prepared.entries.last().map(|(_, id, _, _)| id.as_str()),
        );
        if let Some((_, id, role, blocks)) = prepared.entries.last()
            && role == "assistant"
        {
            pane.activity_turn.update(id, blocks, running, now, reduced);
        } else {
            pane.activity_turn = SideActivity::default();
        }
        let marks = &pane.activity_turn.marks;
        if animate || ordinary_exit.is_some() || !marks.is_empty() {
            window.request_animation_frame();
        }
        let rows: Vec<AnyElement> = prepared
            .entries
            .iter()
            .flat_map(|(index, id, role, blocks)| {
                let row = RowContext {
                    order: (*index as u64) << 24,
                    ..rc.clone()
                };
                crate::transcript::render_chat_message_blocks_with_activity(
                    id, role, blocks.clone(), &row, marks,
                )
            })
            .collect();
        let has_stream = pane.stream.is_some();
        let submitting = pane.submitting;
        let question_active = pane_question;
        let error_text = pane_error.clone();
        let queued = pane_queued.clone();
        let subscribing = pane_subscribing;
        let scroll = pane_scroll;
        let empty = has_stream
            && !running
            && !submitting
            && !question_active
            && error_text.is_none()
            && (messages_empty || messages_text_empty);
        div()
            .id(format!("sidechat-{id}"))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .max_w(zpx(column + 32.))
            .mx_auto()
            .pt_2()
            .pb_4()
            .child(
                div()
                    .id("sidechat-transcript")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .when(empty, |d| {
                        d.flex().items_center().justify_center().px_4().child(
                            div()
                                .max_w(zpx(240.))
                                .text_center()
                                .t_body()
                                .text_color(c(t.text_muted))
                                .child("Ask a follow-up without interrupting the main chat."),
                        )
                    })
                    .when(subscribing, |d| {
                        d.child(
                            div()
                                .px_4()
                                .t_small()
                                .text_color(c(t.text_muted))
                                .child("Opening sidechat…"),
                        )
                    })
                    .children(rows)
                    .when_some(loader, |d, loader| {
                        d.child(loader.render_with_label(clock_epoch, loader_label))
                    })
                    .when_some(ordinary_exit, |d, exit| {
                        d.child(div().relative().w_full().children(
                            exit.render(t, Instant::now(), clock_epoch, reduced, 14.)
                        ))
                    }),
            )
            .when(queued.count > 0, |d| {
                d.child(
                    div()
                        .border_t_1()
                        .border_color(c(t.border))
                        .pt_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .t_caption()
                                .text_color(c(t.text_muted))
                                .child(format!("{} queued", queued.count)),
                        )
                        .children(
                            queued
                                .previews
                                .iter()
                                .map(|preview| div().t_caption().truncate().child(preview.clone())),
                        ),
                )
            })
            .children(
                error_text
                    .as_ref()
                    .map(|error| div().t_small().text_color(c(t.danger)).child(error.clone())),
            )
            .child(div().px_4().child(input))
            .into_any_element()
    }
}

fn control(id: impl Into<gpui::ElementId>, t: Tokens) -> gpui::Stateful<gpui::Div> {
    control_base(id, t)
        .cursor_pointer()
        .hover(move |d| d.bg(c(t.hover)))
        .active(|d| d.opacity(crate::style::PRESS_OPACITY))
}

fn control_base(id: impl Into<gpui::ElementId>, t: Tokens) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .rounded(crate::style::r_md())
        .t_caption()
        .text_color(c(t.text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn observe(labels: &mut LiveToolLabels, event: Value) {
        labels.observe(&serde_json::from_value(event).unwrap());
    }

    #[test]
    fn sidechat_shows_a_generated_label_before_the_tool_row_arrives() {
        let mut labels = LiveToolLabels::default();
        assert_eq!(labels.latest(), None);
        observe(&mut labels, json!({
            "type": "tool_label", "tool_id": "read", "label": "Reading the project config",
        }));
        assert_eq!(labels.latest(), Some("Reading the project config"));

        // Some harnesses can name a call before sending its start event.
        observe(&mut labels, json!({
            "type": "tool_started", "tool_id": "read", "name": "read", "input_bytes": 0,
        }));
        assert_eq!(labels.latest(), Some("Reading the project config"));
        observe(&mut labels, json!({
            "type": "tool_label", "tool_id": "read", "label": "Checking the project settings",
        }));
        assert_eq!(labels.latest(), Some("Checking the project settings"));
    }

    #[test]
    fn sidechat_clears_labels_per_call_and_at_turn_end() {
        let mut labels = LiveToolLabels::default();
        for (id, label) in [("read", "Reading the config"), ("test", "Running the tests")] {
            observe(&mut labels, json!({
                "type": "tool_started", "tool_id": id, "name": id, "input_bytes": 0,
                "label": label,
            }));
        }
        assert_eq!(labels.latest(), Some("Running the tests"));
        observe(&mut labels, json!({
            "type": "tool_finished", "tool_id": "test", "summary": "", "output_bytes": 0,
        }));
        assert_eq!(labels.latest(), Some("Reading the config"));
        observe(&mut labels, json!({
            "type": "done", "status": { "type": "completed" },
        }));
        assert_eq!(labels.latest(), None);
    }
}
