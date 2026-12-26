//! The Keel window: state and behavior here, rendering split by region.

mod attached_menu;
mod automations;
mod bots;
mod dm_history;
mod browser_panel;
mod chat_timeline;
mod composer_todo;
mod composer_images;
mod composer_view;
mod confirm_modal;
pub(crate) mod controls;
mod design_chat;
mod design_frame_agent;
mod dev;
#[cfg(debug_assertions)]
mod dev_motion;
mod dotify;
mod dotify_ui;
pub(crate) use tooltip::Tip;
mod files_panel;
mod frame_mentions;
mod gitlab;
mod keyboard;
mod main_pane;
mod main_route;
mod mcp;
mod mcp_discover;
mod mention_inline;
mod model_picker;
mod provider_usage;
mod model_retry;
mod overlay_routing;
mod plan_panel;
mod projects;
mod prompt_suggestion;
mod question;
mod right_panel;
mod session_summary;
mod settings;
mod sidebar;
mod sidechat;
mod skills;
mod terminal_panel;
mod timer_pill;
pub(crate) mod tooltip;
mod transcript_list;
mod updates;

/// A receipt line for the transcript, drawn like the card's own receipt.
pub(crate) fn receipt_line_el(line: &crate::approval::ReceiptLine, t: Tokens) -> gpui::Div {
    question::receipt_content(line, t, 1.0)
}

/// A receipt's arguments, read-only, as the card showed them.
pub(crate) fn receipt_args_el(args: &[(String, String)], t: Tokens) -> gpui::Div {
    question::args_block(args, t, None)
}

use crate::hover_fade::HoverFadeExt;
use crate::style::zpx;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, KeyDownEvent, PathPromptOptions,
    SharedString, Subscription, Task, Window,
};
use gpui_base::input::{InputEditorStyle, InputEvent, InputState, TextareaState};
use keel_proto::{AgentEvent, ChatStatus, RpcStreamItem, SubscribeEvent, TurnStatus};
use keel_rpc::RpcClient;
use keel_theme::{Tokens, os_reduced_motion};

use crate::composer::{
    HarnessOption, ModelList, PrimaryButtonAction, QuestionPanelState, compute_button_action,
};
use crate::markdown::{ImageRef, MessageBlockState, TranscriptBlock};
use crate::state::{AppState, ChatItem};
use crate::style::c;
use crate::transcript::TranscriptState;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnLayout {
    Agent,
    SharedBot,
    Direct,
}

/// Keep adjacent paragraphs in one bubble. Shared mentions retain their
/// existing inline code and tables. In a DM those are separate attachments.
fn group_bot_reply_rows(
    head: &str,
    rows: Vec<TranscriptBlock>,
    layout: TurnLayout,
) -> Vec<TranscriptBlock> {
    fn is_bubble_prose(block: &TranscriptBlock, layout: TurnLayout) -> bool {
        match block {
            TranscriptBlock::Paragraph { .. }
            | TranscriptBlock::Heading { .. }
            | TranscriptBlock::List { .. }
            | TranscriptBlock::Quote { .. }
            | TranscriptBlock::Rule { .. } => true,
            TranscriptBlock::Table { .. } | TranscriptBlock::Code { .. } => {
                layout == TurnLayout::SharedBot
            }
            TranscriptBlock::Interim(inner) => is_bubble_prose(inner, layout),
            _ => false,
        }
    }

    let mut out = Vec::with_capacity(rows.len());
    let mut group: Vec<TranscriptBlock> = Vec::new();
    let mut group_ix = 0usize;

    let flush =
        |group: &mut Vec<TranscriptBlock>, out: &mut Vec<TranscriptBlock>, group_ix: &mut usize| {
            if group.is_empty() {
                return;
            }
            let blocks = std::mem::take(group);
            out.push(TranscriptBlock::UserMessage {
                id: format!("{head}#bot-bubble-{}", *group_ix),
                text: String::new(),
                blocks,
            });
            *group_ix += 1;
        };

    for row in rows {
        if is_bubble_prose(&row, layout) {
            group.push(row);
        } else {
            // A tool call separates the opening message from later prose,
            // even when the tool row itself is hidden. Reasoning does not.
            if matches!(&row, TranscriptBlock::ToolGroup { .. })
                || !crate::transcript::is_bot_hidden_trace_block(&row)
            {
                flush(&mut group, &mut out, &mut group_ix);
            }
            out.push(row);
        }
    }
    flush(&mut group, &mut out, &mut group_ix);
    out
}

struct BubbleMenu {
    position: gpui::Point<gpui::Pixels>,
    focus_return: Option<gpui::FocusHandle>,
    author: String,
    bot_id: Option<String>,
    text: Option<String>,
    image: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
struct ReplyDraft {
    author: String,
    excerpt: String,
    bot_id: Option<String>,
}

impl ReplyDraft {
    fn with_message(&self, message: &str) -> String {
        let author = self.author.split_whitespace().collect::<Vec<_>>().join(" ");
        let quoted = self
            .excerpt
            .lines()
            .map(|line| format!("> {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("> Replying to {author}\n>\n{quoted}\n\n{message}")
    }
}

/// One message of the active chat: role plus its incremental block parse.
struct MsgEntry {
    role: String,
    /// The bot that wrote this assistant message on an `@Bot` turn.
    bot_id: Option<String>,
    /// The whole text (all text parts). A user or error message renders
    /// from it; for an assistant message it feeds file and MR detection.
    blocks: MessageBlockState,
    /// An assistant message's thinking, tool calls and text, in stream order.
    steps: Vec<crate::turn::Step>,
    /// Images on a user message, shown above its text.
    images: Vec<ImageRef>,
    /// Validated Design Frames references attached to a user message.
    design_refs: Vec<crate::frame_tag::FrameTag>,
}

impl MsgEntry {
    fn standalone_rows(&self) -> Vec<TranscriptBlock> {
        let id = &self.blocks.message_id;
        if self.role == "error" {
            // Provider errors are diagnostic text, not Markdown. Keep the original
            // reason together, without interpreting it as links or markup.
            return vec![TranscriptBlock::Paragraph {
                id: format!("{id}#0"),
                content: self.blocks.full_text.clone(),
                spans: Vec::new(),
            }];
        }
        let mut rows = Vec::new();
        if self.role == "user" && !self.design_refs.is_empty() {
            rows.push(TranscriptBlock::DesignFrames {
                id: format!("{id}#user-design-frames"),
                tags: self.design_refs.clone(),
            });
        }
        if !self.images.is_empty() {
            rows.push(TranscriptBlock::Images {
                id: format!("{id}#images"),
                items: self.images.clone(),
            });
        }
        rows.extend(self.blocks.all_blocks());
        if self.role == "user" && !rows.is_empty() {
            return vec![TranscriptBlock::UserMessage {
                id: format!("{id}#bubble"),
                text: self.blocks.full_text.clone(),
                blocks: rows,
            }];
        }
        rows
    }
}

use transcript_list::RowHover;

/// Most images one message carries.
const MAX_IMAGES: usize = 10;

/// An image attached in the composer, stored on the host, not yet sent.
#[derive(Clone)]
struct PendingImage {
    attachment: keel_proto::Attachment,
    /// Normalized host file for the lightbox (and a thumbnail fallback).
    path: std::path::PathBuf,
    visual: composer_images::ReadyImageTile,
}

enum ChatSendSource {
    Composer,
    Explicit(Vec<PendingImage>),
    Hidden,
}

pub struct KeelWindow {
    pub state: AppState,
    pub client: Option<RpcClient>,
    pub transcript: TranscriptState,

    // Active chat: per-chat transcript state, cleared on switch.
    current_chat: Option<String>,
    chat_gen: u64,
    /// Opening a chat with history: `Some(None)` holds the transcript hidden
    /// while its rows arrive and the list lands on the end; `Some(Some(at))`
    /// fades it in from `at`; `None` shows it as is.
    chat_reveal: Option<Option<std::time::Instant>>,
    chat_stream: Option<String>,
    /// Session events that arrived before the `subscribe_chat` response told
    /// us which stream id is ours. Keyed by stream id.
    pending_events: HashMap<String, Vec<SubscribeEvent>>,
    messages: HashMap<String, MsgEntry>,
    /// Message ids in arrival order (the transcript's order), for grouping turns.
    msg_order: Vec<String>,
    dirty: BTreeSet<String>,
    parse_in_flight: bool,
    /// Each turn's file chips (by head message id) and the key they were
    /// computed under. Recomputed only when a tool finishes, a turn ends, or
    /// the chat loads: finding them scans the whole turn and stats files.
    turn_chips: HashMap<String, (TurnChipKey, Option<TranscriptBlock>)>,
    /// The current chat's message views, rebuilt from the engine's push frames.
    doc_views: HashMap<String, serde_json::Value>,
    /// Bumped when a turn ends, so every turn's chips get a fresh look.
    turn_gen: u64,
    /// Bumped when a message gains bot attribution, so the transcript resyncs.
    bot_messages_gen: u64,
    /// Messages whose rows wait for the next batched publish (reasoning
    /// deltas), and the pending publish.
    publish_queue: Vec<String>,
    publish_task: Option<gpui::Task<()>>,
    /// A tool started since the last live text/thinking delta: the next
    /// delta starts a new step instead of extending the previous one.
    step_break: bool,
    /// First message typed before any chat existed; sent once the new chat is
    /// active, with the bot it addressed.
    pending_first_message: Option<(String, String, Option<String>, Vec<PendingImage>)>,

    // Composer, questions, rename.
    composer: Entity<TextareaState>,
    draft_save: Option<Task<()>>,
    /// Restores native annotations on in-process chat switches. Persisted
    /// settings still keep only the main composer's ordinary draft text.
    frame_draft_tokens: HashMap<String, gpui_base::input::InputContent>,
    prompt_suggestion: Option<String>,
    /// When the current suggestion arrived; its pill fades in from there.
    prompt_suggestion_at: Option<std::time::Instant>,
    /// The suggestion pill's entry/exit, and whether a click on it is what
    /// hid it (that exit plays; keyboard ones cut).
    suggestion_pill: composer_view::PillMotion,
    suggestion_pill_clicked: bool,
    suggestion_revision: u64,
    suggestion_key: Option<u64>,
    suggestion_task: Option<Task<()>>,
    composer_placeholder: String,
    pub(super) summary_hover: session_summary::SessionSummaryHover,
    question_panels: HashMap<String, QuestionPanelState>,
    question_input: Entity<TextareaState>,
    focus_question: bool,
    question_exit: Option<question::QuestionExit>,
    question_dock: question::QuestionDock,
    /// Locally resolved questions whose chat status may still say waiting.
    question_resolved: std::collections::HashSet<String>,
    /// MR cards' Merge buttons that are armed, merging or failed, by row id.
    mr_merges: HashMap<String, crate::transcript::MergeUi>,
    /// MR cards currently refreshing or failed, by row id.
    mr_fetches: HashMap<String, crate::transcript::CardFetchUi>,
    /// MR card keys (`chat|message|part`) already auto-hydrated once this launch.
    mr_auto_hydrated: HashSet<String>,
    /// Risky Run buttons clicked once, by row id.
    armed_runs: std::collections::HashSet<String>,
    // Subagents of the active chat: engine `subagents.{id}` views by id,
    // the one whose session replaces the transcript, and what the harness
    // shows of them.
    subagents: BTreeMap<String, serde_json::Value>,
    /// Local intent only; successful dispatch is not proof of termination.
    subagent_stops: HashSet<String>,
    // The transcript needs to know when inline metadata changes without
    // copying and comparing entire subagent conversations on every frame.
    subagents_gen: u64,
    subagent_open: Option<String>,
    /// Active directional drill-in or back-out animation: `(started_at, leaving, id)`.
    subagent_drill: Option<(std::time::Instant, bool, String)>,
    /// Floating composer subagent pill presence: `(started_at, entering, from_progress)`.
    subagent_pill_anim: Option<(std::time::Instant, bool, f32)>,
    subagent_pill_count: usize,
    subagent_caps: keel_proto::SubagentCaps,
    rename_input: Entity<InputState>,
    chat_title_input: Entity<InputState>,
    renaming_chat: Option<String>,
    chat_title_anim: Option<(String, String, u64)>,
    show_chat_menu: bool,
    chat_menu_anchor: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    focus_handle: FocusHandle,
    input_style_for: Option<Tokens>,

    // Pickers.
    harnesses: Vec<HarnessOption>,
    models: HashMap<String, ModelList>,
    models_loading: HashSet<String>,
    /// When a harness's models arrived after its skeleton showed: the model
    /// section crossfades and glides from that instant.
    models_ready_at: HashMap<String, std::time::Instant>,
    /// Dev demo (`KEEL_DEMO_MODEL_LOADER`): the model picker opens and holds
    /// its loading skeleton, for a window screenshot.
    demo_model_loader: bool,
    models_error: HashMap<String, String>,
    selected_harness: String,
    selected_model: String,
    selected_effort: String,
    /// Sticks across new chats; sent as Ask where the harness lacks it.
    selected_permission: keel_proto::PermissionMode,
    /// Plan toggle on the hero, before a chat exists. A chat stores its own.
    plan_mode_draft: bool,
    /// Plan cards keyed by row id: edits, annotations, phase, and the fixture.
    plan_cards: HashMap<String, crate::plan::CardState>,
    /// Remembered approval mode per session/chat id.
    plan_approval_modes: HashMap<String, crate::plan::ApprovalMode>,
    /// Right-panel Plan Spec drawer state.
    plan_panel: plan_panel::PlanPanelState,
    /// When set, the composer shows an active "Revising Plan vN" context chip.
    plan_revising_row: Option<String>,
    /// Debug fixture: keep the injected plan row when the session republishes.
    dev_plan_lock: bool,
    show_permission_menu: bool,
    /// The chip's mode before the latest pick, for its roll (`permission_roll` > 0).
    permission_prev: keel_proto::PermissionMode,
    permission_roll: u64,
    model_chip_w: composer_view::ChipWidth,
    effort_chip_w: composer_view::ChipWidth,
    permission_chip_w: composer_view::ChipWidth,
    composer_picker: Option<composer_view::Picker>,
    /// The model chip's label roll: the provider and label before the latest
    /// change, the roll's number, and whether it rolls up (later in the list)
    /// or down.
    model_prev_provider: Option<String>,
    model_prev: String,
    model_roll: u64,
    model_roll_up: bool,
    /// The effort chip's label roll: previous label, roll generation, and direction.
    effort_prev: String,
    effort_roll: u64,
    effort_roll_up: bool,
    /// The hero branch chip's label width, easing between labels.
    branch_chip_w: Option<crate::motion::WidthTween>,
    /// The composer input's height, easing as lines come and go; its
    /// measured natural height (0 until measured); hero or docked when set.
    composer_h: Option<crate::motion::WidthTween>,
    composer_natural: std::rc::Rc<std::cell::Cell<f32>>,
    composer_h_hero: bool,
    /// One line of composer text, tall: the least input height measured.
    composer_line_h: f32,
    /// The docked composer's layout at its width (inline or stacked, chips
    /// compacted), the panel's measured width, and the controls cluster's
    /// width as last measured at each compaction level.
    composer_fit: composer_view::ComposerFit,
    composer_fit_known: bool,
    /// When the composer last moved between inline and stacked.
    composer_fit_at: Option<std::time::Instant>,
    composer_panel_w: std::rc::Rc<std::cell::Cell<f32>>,
    composer_ctrl_w: std::rc::Rc<std::cell::RefCell<[f32; 3]>>,
    todo_state: composer_todo::TodoTrayState,
    /// Its label now and before the last change, with their widths, and
    /// the change count that names the roll animation.
    branch_label: crate::motion::RollingLabel,
    branch_label_w: f32,
    branch_prev_w: f32,

    pub(super) show_projects_menu: bool,
    pub(super) project_select_mode: bool,
    pub(super) selected_projects: Vec<String>,
    pub(super) project_select_mode_gen: u64,
    pub(super) project_select_leaving: Option<u64>,
    confirming_delete_projects: Option<projects::ProjectRemoval>,
    pub(super) delete_projects_confirm_gen: u64,
    delete_projects_confirm_leaving: Option<(u64, projects::ProjectRemoval)>,
    confirm: confirm_modal::ConfirmState,

    pub(super) project_modal_open: bool,
    pub(super) project_modal_leaving: Option<u64>,
    pub(super) project_modal_gen: u64,

    pub(super) os_reduced_motion: bool,
    #[cfg(debug_assertions)]
    dev_motion_override: dev_motion::MotionOverride,
    /// A drag on the sidebar's edge is in progress.
    resizing_sidebar: bool,
    // Logical positions, offsets and shared entrance times for visible sidebar rows.
    row_order: HashMap<String, f32>,
    row_order_filter: Option<Option<String>>,
    row_glide: HashMap<String, (f32, std::time::Instant)>,
    row_enter: HashMap<String, std::time::Instant>,
    sidebar_folds: HashMap<String, crate::motion::FoldMotion>,
    sidebar_chat_menu: Option<String>,
    sidebar_chat_menu_last: Option<String>,
    sidebar_search_open: bool,
    sidebar_search_trigger: FocusHandle,
    sidebar_compact: bool,
    sidebar_plus_menu: bool,
    peek_motion: Option<crate::motion::FoldMotion>,
    timeline_view: Entity<chat_timeline::ChatTimelineView>,
    timeline_sync_key: Option<chat_timeline::TimelineSyncKey>,
    timeline_scroll_until: std::rc::Rc<std::cell::Cell<Option<std::time::Instant>>>,
    sidebar_view: Entity<sidebar::SidebarView>,
    sidebar_latched: std::rc::Rc<std::cell::Cell<bool>>,
    sidebar_sync_key: Option<(Tokens, u64)>,
    transcript_list: Entity<transcript_list::TranscriptListView>,
    transcript_sync_key: Option<main_pane::TranscriptSyncKey>,
    mr_hydrated_for: Option<(String, u64)>,
    composer_was_empty: bool,
    composer_was_blank: bool,
    pub(super) last_sent_prompt: Option<(String, String)>,
    pub(super) pending_composer_restore: Option<(String, String)>,
    /// Sent, and nothing visible has come back yet: show the thinking row.
    awaiting_first_output: bool,
    /// What the loader says: verbs for the current phase, and when and with
    /// which seed this turn started (so verbs rotate, and differ per turn).
    loader_verbs: &'static [&'static str],
    model_retries: model_retry::ModelRetries,
    loader_seed: (std::time::Instant, usize),
    /// The live trace line's wording, and the one it is fading from.
    step_line: Option<StepLine>,
    tool_lines: HashMap<String, StepLine>,
    /// Dev only (`live` socket command): the open chat's last turn renders
    /// as if it were still running, optionally naming `dev_step`.
    pub(super) dev_live: bool,
    pub(super) dev_step: Option<String>,
    /// Transcript row the inline loader was attached to last frame, so the
    /// rows it leaves and joins get remeasured.
    loader_row: Option<usize>,
    /// When the inline loader began its entrance, and (row, when) it began
    /// leaving after the run ended.
    loader_at: Option<std::time::Instant>,
    /// The next publish animates its rows even if the chat is idle (a fold the user toggled).
    row_motion_once: bool,
    loader_exit: Option<(usize, std::time::Instant)>,
    activity_tail: crate::trace_view::ActivityTail,
    empty_activity_tail: crate::trace_view::ActivityTail,
    /// Retained until the typing indicator finishes handing off to the reply.
    loader_bot: Option<main_pane::BotLoader>,
    bot_loader_presence: crate::motion::Presence,
    bot_loader_reply: Option<String>,
    /// Tagged `@Bot` id(s) awaiting their first assistant message per chat (before `note_assistant` lands).
    pending_target_bots: HashMap<String, Vec<String>>,
    submitted_sends: HashMap<String, Option<String>>,
    queued_sends: keel_proto::rpc::QueuedSends,
    /// The queued-message card's retained content and eased presence.
    queue_card: main_pane::QueueCard,
    /// Turn heads that were last published with `streaming = true`, so a following
    /// handoff/turn settles any prior turn even if `Running` arrived first.
    streaming_turns: HashSet<String>,
    /// Published output at Stop, keyed by the message preceding this run.
    /// Late document frames and background parses may still settle its work.
    stopped_replies: HashMap<String, std::rc::Rc<[TranscriptBlock]>>,
    /// Rows at the last render: the row that was last keeps its tail room
    /// cached until remeasured.
    tail_len: usize,
    /// Last sidebar open/close, so the width can animate. The counter names
    /// the animation so each toggle replays it.
    sidebar_anim: Option<(std::time::Instant, u64)>,
    /// The instant this frame samples the sidebar and right panel slides at.
    /// One clock per frame: the sidebar's width, the pane's left edge and the
    /// reading column (and its composer) all read the same progress, so a
    /// box laid out from two of them can't land a few px apart mid-slide.
    frame_now: std::cell::Cell<Option<std::time::Instant>>,
    /// How open the sidebar was when the current toggle began (0 shut, 1
    /// open): a toggle mid-slide turns around from where the panel is.
    sidebar_from: f32,
    /// Last right sidepanel open/close (browser, files, terminal), so the chat width animates smoothly.
    right_panel_anim: Option<(std::time::Instant, u64)>,
    /// How open the right sidepanel was when the current toggle began (0 shut, 1 open).
    right_panel_from: f32,
    /// Debug: the per-frame layout trace `ui-dev.sock`'s `trace` reads.
    geo_trace: std::rc::Rc<dev::GeoTrace>,
    dev_redraw: Option<gpui::Task<()>>,
    /// Named groups of folders (`{data_dir}/projects.json`).
    projects: projects::Projects,
    bots: bots::BotsUi,
    automations: automations::AutomationsUi,
    /// New-chat hero: shown last frame, when it last went away (for the
    /// composer's drop to the bottom), and a counter naming its animations.
    main_page: main_route::MainPage,
    rendered_route: main_route::MainRoute,
    /// Hero → chat exit progress (0..1) and last tick. Advances at most one
    /// 60 Hz frame per paint (same idea as `page_at`), so a slow first
    /// history build delays the glide rather than skipping half of it.
    hero_exit: Option<(f32, std::time::Instant)>,
    hero_gen: u64,
    /// Measured, not guessed: where the hero composer panel was last painted,
    /// where the docked composer's slot is, and the hero position captured
    /// when the hero went away (the drop starts exactly there).
    hero_panel: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    model_chip_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    picker_chip_bounds: [std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>; 4],
    permission_chip_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// The docked composer's height: it floats over the transcript's foot.
    dock_h: std::rc::Rc<std::cell::Cell<f32>>,
    /// `dock_h` as the newest row was last measured with.
    tail_dock_h: f32,
    /// Where the hero title was last painted, so it can fade out in place.
    hero_title: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    dock_slot: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    hero_from: Option<gpui::Bounds<gpui::Pixels>>,
    /// A first message was sent from the hero and its chat is being created:
    /// the hero leaves now instead of after the round trip.
    creating_chat: bool,
    /// Collapsed sidebar peeking as a floating panel (hover on the toggle),
    /// the pending close once the pointer leaves, and a counter naming the
    /// slide-in so each peek replays it.
    sidebar_peek: bool,
    /// `KEEL_FRAME_LOG`: frame timing during sidebar toggles.
    frame_probe: crate::frame_probe::FrameProbe,
    /// Sliding back out: still drawn until its exit finishes.
    peek_closing: bool,
    peek_close: Option<Task<()>>,
    peek_gen: u64,
    /// Settings sheet (⌘,): focusable, paint-only during departure, or absent.
    settings_surface: overlay_routing::SettingsSurface,
    last_settings_toggle: Option<std::time::Instant>,
    modal_focus: overlay_routing::ModalFocus,
    settings_gen: u64,
    /// Active category in the split-pane Settings layout. The generation and
    /// timestamp replay the tab body's opacity fade; the rail pill springs
    /// on its own stable id.
    settings_tab: settings::SettingsTab,
    settings_tab_gen: u64,
    settings_tab_at: Option<std::time::Instant>,
    settings_tab_forward: bool,
    settings_detail_scroll: gpui::ScrollHandle,
    /// The previous main route while the current page transitions in.
    page_from: main_route::MainRoute,
    /// (progress 0..1, last frame).
    page_at: Option<(f32, std::time::Instant)>,
    harness_status: Option<Vec<settings::HarnessStatus>>,
    external_agents_refreshing: bool,
    expanded_agent_tools: Option<String>,
    /// Settings → Accounts: the sign-in in progress (provider id and its
    /// last status), and the provider that just landed, whose "Connected"
    /// fades in once (the number names that entrance).
    sign_in: Option<(String, settings::SignInUi)>,
    auth_landed: Option<(String, u64)>,
    /// Settings → Accounts: inline API key editor, collapsing exit, two-click
    /// disconnect/remove confirmation `(provider, seq)`, per-row transition
    /// generation, and in-flight disconnect/remove provider.
    api_key_input: Entity<InputState>,
    api_key_edit: Option<settings::ApiKeyEditState>,
    api_key_closing: Option<(String, u64)>,
    account_confirm: Option<(String, u64)>,
    account_confirm_gen: u64,
    account_state_seq: HashMap<String, u64>,
    account_busy: Option<String>,
    /// Settings → Accounts: the custom endpoint card and its three fields.
    custom: settings::CustomEndpointUi,
    custom_name_input: Entity<InputState>,
    custom_url_input: Entity<InputState>,
    custom_key_input: Entity<InputState>,
    custom_models_input: Entity<InputState>,
    mcp: mcp::McpUi,
    mcp_name_input: Entity<InputState>,
    mcp_command_input: Entity<InputState>,
    mcp_args_input: Entity<InputState>,
    mcp_url_input: Entity<InputState>,
    mcp_env_input: Entity<TextareaState>,
    mcp_headers_input: Entity<TextareaState>,
    /// The MCP page's search, and one masked field per secret a catalog
    /// server asks for.
    mcp_filter: Entity<InputState>,
    mcp_secret_inputs: Vec<Entity<InputState>>,
    /// Settings → Browser: the allowed-sites list, and whether it has been
    /// filled from the saved list since Settings opened.
    browser_sites: Entity<InputState>,
    browser_sites_synced: bool,
    /// Dotify: the timer pill's work clock (see `dotify.rs`).
    dotify: dotify::DotifyUi,
    dotify_token: Entity<InputState>,
    dotify_search: Entity<InputState>,
    dotify_desc: Entity<TextareaState>,
    /// Monotonic id for account sign-in landings and API-key editor sequences.
    switch_gen: u64,
    /// Settings → Skills, and the filter field on that drill-in.
    skills: skills::SkillsPage,
    skills_filter: Entity<InputState>,
    shortcuts_filter: Entity<InputState>,
    shortcut_recording: Option<settings::ShortcutRecordingState>,
    shortcut_reset_confirm: Option<u64>,
    sidebar_history: sidebar::SidebarHistory,
    chats_filter: Entity<InputState>,
    chat_list_scroll: gpui::ScrollHandle,
    bots_filter: Entity<InputState>,
    dm_history: Option<dm_history::History>,
    dm_find: Option<dm_history::History>,
    dm_find_fx: crate::motion::Presence,
    dm_find_gen: u64,
    dm_shared_motion: Option<main_pane::DmSharedMotion>,
    /// Settings → Memory.
    memory: settings::MemoryPage,
    /// Settings → Updates and the relaunch flow (`updates.rs`).
    updates: updates::UpdateUi,
    memory_desc: Entity<InputState>,
    memory_body: Entity<TextareaState>,
    /// The `@` menu while a reference is being typed: where its `@` is, the
    /// text after it, and the highlighted row. Paths are fetched once per
    /// folder and kept.
    mention: Option<Mention>,
    /// The menu as last drawn, to see it open or close; the counter that
    /// replays its rows' cascade per opening; and a closed menu's snapshot
    /// fading out (with its exit number, from its own counter).
    mention_shown: Option<Mention>,
    mention_gen: u64,
    mention_leaving: Option<(u64, Mention)>,
    mention_leave_gen: u64,
    folder_paths: HashMap<String, Vec<String>>,
    /// Slash commands per harness and folder (`harness\0folder`), fetched
    /// once when `/` is first typed there.
    commands: HashMap<String, Vec<SlashCommand>>,
    commands_loading: HashSet<String>,
    folder_paths_loading: HashSet<String>,
    /// The zoom-level pill: which zoom change it's showing (names its fade),
    /// and the timer that removes it.
    /// The bool: it was already up, so this change shouldn't replay the entrance.
    zoom_toast: Option<(u64, bool)>,
    zoom_toast_task: Option<Task<()>>,
    /// Sidebar multi-select: chosen chats in click order, the row a ⇧-click
    /// range starts from, and the chats awaiting delete confirmation.
    pub(super) select_mode: bool,
    selected_chats: Vec<String>,
    select_anchor: Option<String>,
    confirming_delete_chats: Option<Vec<String>>,
    /// Replays the centered delete modal's entrance.
    delete_confirm_gen: u64,
    /// Exit draw: generation + the ids the modal still shows while fading out.
    delete_confirm_leaving: Option<(u64, Vec<String>)>,
    /// Replays the delete-folder modal's entrance.
    delete_space_gen: u64,
    /// Exit draw: generation + the folder the modal still shows while fading out.
    delete_space_leaving: Option<(u64, String)>,
    /// Entry replay for the select-mode checkmarks and bar.
    select_mode_gen: u64,
    /// Exit generation while the bar and checks fade out after Clear.
    select_leaving: Option<u64>,
    /// Rows playing their leave animation before the delete lands.
    rows_exiting: Vec<String>,
    rows_exit_gen: u64,
    /// Fullscreen hides the traffic lights, so nothing leaves room for them.
    fullscreen: bool,
    /// The GitLab project a new chat's issue lives in (optional): its host
    /// and project, the projects to pick from across connected hosts, and
    /// its open issues for the `@` menu. `None` lists = not loaded yet.
    issue_repo: Option<(String, gitlab::Project)>,
    repo_projects: Option<Result<Vec<(String, gitlab::Project)>, String>>,
    repo_projects_loading: bool,
    repo_issues: Option<Vec<gitlab::Issue>>,
    /// The hero pickers' shared search (folder, branch, repo: one menu is
    /// open at a time): the box, the query it settled on (applied a beat
    /// after typing stops), and the pending debounce.
    picker_filter: Entity<InputState>,
    picker_query: String,
    picker_filter_task: Option<Task<()>>,
    /// The model menu's highlight, folds and scroll.
    model_menu: model_picker::ModelMenu,
    provider_usage: provider_usage::UsageCache,
    /// Floating menus open last frame, and those fading out after a close
    /// (key, exit number) until the fade is done. See [`KeelWindow::menu_phase`].
    menus_open: HashSet<SharedString>,
    menus_leaving: HashMap<SharedString, u64>,
    /// Numbers those fades.
    menu_leave_gen: u64,
    /// Numbers each composer picker chip's chevron flip, per `Picker`, so
    /// opening one menu does not spin the others.
    picker_chevron_gen: [u64; 4],
    /// Escape asked for the next frame's menu closes to skip their fade.
    menus_cut: bool,
    /// Set for one frame from `menus_cut`: menus closing now vanish at once.
    menus_cut_now: bool,
    /// Branches for the branch menu are being fetched (skeleton rows).
    branches_loading: bool,
    /// The hero's branch listing is current for this showing of the hero;
    /// reset when a chat is open so reopening the hero fetches again.
    branches_fresh: bool,
    /// Latest branch fetch; an older one's answer is dropped.
    branch_fetch_gen: u64,
    /// Last known branches per folder: a folder change shows its branch at
    /// once (the chip rolls on that frame) while a refresh runs behind it.
    branch_cache: HashMap<String, keel_rpc::BranchInfo>,
    /// Folders whose branches are being prefetched (folder menu rows).
    branch_prefetching: HashSet<String>,
    /// Why creating the new chat failed (dirty tree, ...), shown at the composer.
    create_error: Option<String>,
    /// A first message whose chat could not be created, put back in the composer.
    restore_draft: Option<String>,
    /// What was picked from the `@` menu (issues, files, folders): chips
    /// above the input, added to the message on send.
    pending_refs: Vec<MentionItem>,
    focus_composer_pending: bool,
    refs_leaving: HashMap<String, u64>,
    refs_gen: u64,
    chip_widths: std::rc::Rc<std::cell::RefCell<HashMap<String, f32>>>,
    /// Chips on their way out (key → exit number) stay in place while they
    /// fold away; widths are measured as they paint, for that fold. The row
    /// number replays the row's open when the first chip arrives.
    /// Folded rows toggled lately, for their open/close motion: row id →
    /// (toggle number, when). Old entries are dropped on the next toggle.
    fold_toggles: HashMap<String, crate::trace_view::ToggleStamp>,
    fold_gen: u64,
    /// Folded rows (tool groups, thinking) the user opened, by row id.
    expanded_tools: HashSet<String>,
    /// Cached `open_lines` map derived from `expanded_tools`; invalidated on toggle.
    open_lines_cache: Option<std::rc::Rc<HashMap<String, bool>>>,
    /// ⌘⌥E: every turn shows its steps instead of "Show works".
    expand_steps: bool,
    /// Phase origin for trace shimmers, shared by every line.
    clock_epoch: std::time::Instant,
    /// Repaints trace motion while a fold glides or a step runs.
    motion_ticker: Option<gpui::Task<()>>,
    /// The transcript row under the mouse, for its message's Copy button.
    hovered_row: std::rc::Rc<RowHover>,
    /// A code block just copied, for the brief "Copied" check.
    copied: Option<(String, std::time::Instant)>,
    /// Images waiting in the composer, and how many are still being stored.
    pending_images: Vec<PendingImage>,
    attaching: usize,
    // An unsent project prompt has no chat id yet. Track the rendered owner
    // separately from the requested route until sync_active_chat swaps inputs.
    draft_project: Option<String>,
    project_prompts: HashMap<String, gpui_base::input::InputContent>,
    reference_drafts: HashMap<Option<String>, Vec<MentionItem>>,
    image_drafts: HashMap<Option<String>, Vec<PendingImage>>,
    image_jobs: HashMap<uuid::Uuid, composer_images::Job>,
    /// The last thumbnails while their row closes, the close's number, and
    /// the open's number (replayed when the first image arrives).
    images_leaving: Vec<PendingImage>,
    images_gen: u64,
    /// Thumbnails folding away from the middle of the row: where each sat,
    /// it, and its exit number.
    images_folding: Vec<(usize, PendingImage, u64)>,
    images_row_gen: u64,
    /// Full-size image or diagram overlay. Kept through its exit, which
    /// `lightbox_fx` plays.
    lightbox: Option<Lightbox>,
    lightbox_fx: crate::motion::Presence,
    /// Currently open diagram copy dropdown (row_id).
    pub diagram_menu: Option<String>,
    diagram_menu_exit: Option<(String, u64)>,
    diagram_menu_exit_gen: u64,
    bubble_menu: Option<BubbleMenu>,
    bubble_copy_focus: gpui::FocusHandle,
    reply_draft: Option<ReplyDraft>,
    reply_snapshot: Option<ReplyDraft>,
    reply_presence: crate::motion::Presence,
    pub diagram_menu_ix: usize,
    pub diagram_menu_keyboard: bool,
    /// Shells and right-side workspace tabs.
    terminal: terminal_panel::TerminalPanel,
    browser: browser_panel::BrowserPanel,
    files: files_panel::FilesPanel,
    right_panel: right_panel::RightPanel,
    teammate_artifacts: right_panel::TeammateArtifacts,
    sidechats: sidechat::Sidechats,
    /// The docked composer's slot width last frame.
    composer_slot: std::rc::Rc<std::cell::Cell<f32>>,
    /// The docked panel's width cap, as last laid out: where the hero drop
    /// aims, so it lands at the width the panel then keeps.
    composer_max: std::rc::Rc<std::cell::Cell<f32>>,
    /// The error toast, top center. Bumping `notice_gen` replays the entrance.
    status_message: Option<String>,
    notice_gen: u64,
    notice_leaving: bool,
    notice_hold: Option<(u64, Task<()>)>,
    notice_exit: Option<Task<()>>,
    /// The session timer (persisted) and its pill's view state.
    timer: crate::timer::SessionTimer,
    timer_ui: timer_pill::TimerUi,
    /// The menu an outside click just closed. A click on that menu's own
    /// trigger arrives right after, and must not reopen it.
    menu_dismissed: Option<&'static str>,
    /// Chats with alerts you haven't looked at (sidebar marks, Dock badge).
    unread: crate::notify::Unread,
    /// The Dock badge as last set, so it is only touched on change.
    dock_label: Option<String>,
    sound_gate: crate::notify::SoundGate,
    /// The Keel window is the key window (from activation changes).
    window_active: bool,
    /// Settings → Notifications: the sound list is open; the system sounds.
    show_sound_menu: bool,
    sound_menu_scroll_y: Option<gpui::Pixels>,
    system_sounds: Vec<String>,
    sound_preview_epoch: u64,
    sound_preview: Option<crate::notify::NotifyEvent>,
    /// Settings → Sound import: the last failure.
    import_error: Option<String>,
    /// Non-blocking top-edge sweep triggered by ⌘R (`RefreshApp`).
    app_refresh: Option<(std::time::Instant, u64)>,
    app_refresh_gen: u64,
    _subscriptions: Vec<Subscription>,
}

/// Text fields paint text, placeholder, selection and caret only; the
/// container around each field owns its fill and outline.
fn editor_style(t: Tokens) -> InputEditorStyle {
    InputEditorStyle {
        foreground: c(t.text),
        muted_foreground: c(t.text_faint),
        background: gpui::transparent_black(),
        border: gpui::transparent_black(),
        selection: c(t.selection),
        caret: c(t.accent),
        ..Default::default()
    }
}

fn new_command_id() -> uuid::Uuid {
    uuid::Uuid::new_v4()
}

type GitFileStats = HashMap<String, (char, Option<u32>, Option<u32>)>;
static GIT_DIFF_CACHE: LazyLock<Mutex<HashMap<String, Arc<GitFileStats>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static GIT_DIFF_IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn fetch_git_numstats(root: &str) -> GitFileStats {
    let mut numstats: GitFileStats = HashMap::new();
    let root_path = std::path::Path::new(root);
    if root.is_empty() || !root_path.exists() {
        return numstats;
    }

    if let Ok(output) = std::process::Command::new("git")
        .args(["-C", root, "diff", "HEAD", "--numstat", "-z"])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            let mut records = text.split('\0');
            while let Some(record) = records.next() {
                let mut fields = record.splitn(3, '\t');
                let (Some(added), Some(removed), Some(path)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                let path = if path.is_empty() {
                    records.next();
                    records.next().unwrap_or_default()
                } else {
                    path
                };
                numstats.insert(
                    path.to_string(),
                    ('M', added.parse().ok(), removed.parse().ok()),
                );
            }
        }
    }

    if let Ok(output) = std::process::Command::new("git")
        .args(["-C", root, "status", "--porcelain", "-z"])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            let mut entries = text.split('\0');
            while let Some(entry) = entries.next() {
                if entry.len() < 4 {
                    continue;
                }
                let xy = &entry[..2];
                let path = entry[3..].to_string();
                let status = if xy.contains('?') {
                    '?'
                } else if xy.contains('D') {
                    'D'
                } else if xy.contains('A') {
                    'A'
                } else {
                    'M'
                };
                if let Some(s) = numstats.get_mut(&path) {
                    s.0 = status;
                } else {
                    let lines = if status == '?' || status == 'A' {
                        std::fs::read_to_string(root_path.join(&path))
                            .ok()
                            .map(|c| c.lines().count() as u32)
                    } else {
                        None
                    };
                    numstats.insert(path, (status, lines, Some(0)));
                }
            }
        }
    }

    numstats
}

impl KeelWindow {
    pub fn new(
        state: AppState,
        client: Option<RpcClient>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Read once: the OS query is an Objective-C round trip.
        let os_reduced = os_reduced_motion();
        let reduced = state.effective_reduced_motion(os_reduced);
        cx.set_reduce_motion(reduced);
        crate::style::set_zoom(state.ui_settings.zoom.unwrap_or(1.0));

        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("Reply, @file, or /command…")
        });
        let question_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("Type your answer… (Enter to submit)")
        });
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Space name"));
        let chat_title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Chat title"));
        let picker_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let browser_sites = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Empty allows every site · e.g. github.com, localhost:3000")
        });
        let skills_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name"));
        let shortcuts_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts"));
        let chats_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats"));
        let bots_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search teammates"));
        let memory_desc =
            cx.new(|cx| InputState::new(window, cx).placeholder("One line shown in the index"));
        let memory_body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 14)
                .submit_on_enter(false)
        });
        let dotify_token = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Dotify token (with or without Bearer)")
                .masked(true)
        });
        let api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter API key")
                .masked(true)
        });
        let custom_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. LM Studio"));
        let custom_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("http://localhost:11434/v1"));
        let custom_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional")
                .masked(true)
        });
        let custom_models_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. qwen3-coder, llama-3.3-70b"));
        let mcp_name_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("e.g. GitHub");
            input.set_accessibility(mcp::mcp_form_accessibility("Name"));
            input
        });
        let mcp_command_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("npx");
            input.set_accessibility(mcp::mcp_form_accessibility("Command"));
            input
        });
        let mcp_args_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder("-y @modelcontextprotocol/server-github");
            input.set_accessibility(mcp::mcp_form_accessibility("Arguments"));
            input
        });
        let mcp_url_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("https://example.com/mcp");
            input.set_accessibility(mcp::mcp_form_accessibility("Server URL"));
            input
        });
        let mcp_env_input = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .submit_on_enter(false)
                .placeholder("GITHUB_TOKEN=…  (one per line)");
            input.set_accessibility(mcp::mcp_form_accessibility("Environment"));
            input
        });
        let mcp_headers_input = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .submit_on_enter(false)
                .placeholder("Authorization: Bearer …  (one per line)");
            input.set_accessibility(mcp::mcp_form_accessibility("Headers"));
            input
        });
        let mcp_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search servers"));
        let mcp_secret_inputs: Vec<Entity<InputState>> = (0..mcp_discover::MCP_MAX_SECRETS)
            .map(|_| cx.new(|cx| InputState::new(window, cx).masked(true)))
            .collect();
        let dotify_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search projects"));
        let dotify_desc = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 3)
                .submit_on_enter(true)
                .placeholder("Describe the work")
        });

        let browser = browser_panel::BrowserPanel::new(window, cx);
        let files = files_panel::FilesPanel::new(window, cx);
        let subscriptions = vec![
            cx.subscribe_in(
                &browser.address,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.browser_navigate(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => {
                        if this.active_bot().is_some()
                            && this.composer.read(cx).value().trim().is_empty()
                            && this.pending_images.is_empty()
                            && this.pending_refs.is_empty()
                        {
                            return;
                        }
                        this.handle_primary_button(window, cx)
                    }
                    InputEvent::Change => this.on_composer_changed(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &question_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { shift: false, .. } = event {
                        this.submit_question_text(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &rename_input,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.save_rename(cx);
                    }
                },
            ),
            cx.subscribe_in(
                &chat_title_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.save_chat_title_rename(Some(window), cx);
                    }
                    InputEvent::Blur => {
                        this.save_chat_title_rename(None, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &skills_filter,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        this.skills
                            .list_scroll
                            .scroll_to_item(0, gpui::ScrollStrategy::Top);
                        this.skills
                            .catalog_list_scroll
                            .scroll_to_item(0, gpui::ScrollStrategy::Top);
                        this.skills
                            .installed_scroll
                            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                        this.skills
                            .catalog_scroll
                            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                    }
                    cx.notify()
                },
            ),
            cx.subscribe_in(
                &shortcuts_filter,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        this.shortcut_recording = None;
                        this.shortcut_reset_confirm = None;
                        this.settings_detail_scroll
                            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                    }
                    cx.notify()
                },
            ),
            cx.subscribe_in(
                &chats_filter,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::Change = event {
                        this.chat_list_scroll
                            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                        this.row_order_filter = None;
                        this.clear_selection(cx);
                    }
                    if let InputEvent::PressEnter { .. } = event {
                        let query = this.chats_filter.read(cx).value().trim().to_lowercase();
                        if !query.is_empty()
                            && let Some((chat, _)) = this.matching_chats(&query).first()
                        {
                            this.close_menus(cx);
                            this.close_pages();
                            this.state.open_or_focus_tab(&chat.id);
                            this.composer.update(cx, |s, cx| s.focus(window, cx));
                        }
                    }
                    cx.notify()
                },
            ),
            cx.subscribe_in(
                &bots_filter,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::Change = event {
                        this.bots
                            .page_scroll
                            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                    }
                    if let InputEvent::PressEnter { .. } = event {
                        if !this.bots_filter.read(cx).value().trim().is_empty()
                            && let Some(bot) = this.team_rooms(cx).first()
                        {
                            this.open_bot(&bot.id, cx);
                            this.composer.update(cx, |s, cx| s.focus(window, cx));
                        }
                    }
                    cx.notify()
                },
            ),
            cx.subscribe_in(
                &picker_filter,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        this.debounce_picker_query(cx);
                        // One search filters all eligible model sources.
                        if this.model_picker_is_open() {
                            this.model_menu_search_acp(cx);
                            cx.notify();
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &dotify_search,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        this.dotify_search_changed(cx);
                    }
                },
            ),
            cx.subscribe_in(
                &dotify_desc,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::PressEnter { shift: false, .. } = event {
                        if this.dotify.flow.view == crate::dotify::View::Edit {
                            this.dotify_save_edit(cx)
                        } else {
                            this.dotify_clock_in(cx)
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &dotify_token,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        if !this.dotify.connect_btn.busy() {
                            this.dotify_connect(window, cx);
                        }
                    }
                    InputEvent::Change => {
                        if this.dotify.connect_error.take().is_some() {
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &api_key_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.save_api_key(window, cx);
                    }
                    InputEvent::Change => {
                        if let Some(edit) = &mut this.api_key_edit
                            && edit.error.take().is_some()
                        {
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &custom_url_input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.check_custom_endpoint(cx),
                    InputEvent::Change => this.custom_inputs_changed(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &custom_key_input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.check_custom_endpoint(cx),
                    InputEvent::Change => this.custom_inputs_changed(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &custom_models_input,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        this.custom.save_error = None;
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &mcp_name_input,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        this.mcp_inputs_changed(cx);
                    }
                },
            ),
            cx.subscribe_in(
                &mcp_command_input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.test_mcp_server(cx),
                    InputEvent::Change => this.mcp_inputs_changed(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &mcp_args_input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.test_mcp_server(cx),
                    InputEvent::Change => this.mcp_inputs_changed(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &mcp_url_input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.test_mcp_server(cx),
                    InputEvent::Change => this.mcp_inputs_changed(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &mcp_env_input,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        this.mcp_inputs_changed(cx);
                    }
                },
            ),
            cx.subscribe_in(
                &mcp_headers_input,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        this.mcp_inputs_changed(cx);
                    }
                },
            ),
            cx.subscribe_in(
                &custom_name_input,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    // Save is enabled by the name, so every edit repaints.
                    if let InputEvent::Change = event {
                        this.custom.save_error = None;
                        cx.notify();
                    }
                },
            ),
            // Coming back to Keel reads the chat on screen (and syncs Dotify).
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                if this.window_active {
                    this.os_reduced_motion = os_reduced_motion();
                    this.sync_effective_reduced_motion(cx);
                    this.mark_current_read(cx);
                } else if this.end_right_panel_resize() {
                    cx.notify();
                }
                this.dotify_on_activation(cx);
            }),
        ];
        // Global keystroke interceptors ahead of all focus, sheets, and inputs:
        // Active shortcut recorder captures the next keystroke before any binding runs.
        // OpenSettings shortcut (default ⌘,) toggles Settings (both opening and closing).
        // Model menu navigates search/selection while open.
        let weak = cx.entity().downgrade();
        let mut subscriptions = subscriptions;
        subscriptions.push(cx.subscribe_in(
            &mcp_filter,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    this.mcp_filter_changed(cx);
                }
            },
        ));
        for input in &mcp_secret_inputs {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.add_detail_mcp_server(false, window, cx),
                    InputEvent::Change => this.mcp_secret_changed(cx),
                    _ => {}
                },
            ));
        }
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = weak.upgrade() else { return };
            if this.read(cx).browser.handle.window_id() != window.window_handle().window_id() {
                return;
            }
            if this.read(cx).menu_dismissed.is_some() {
                this.update(cx, |this, _| this.clear_menu_click_handoff());
            }
            let ks = &event.keystroke;
            if this.read(cx).is_recording_shortcut() {
                this.update(cx, |this, cx| this.handle_shortcut_record_keystroke(ks, cx));
                cx.stop_propagation();
                return;
            }
            let os = cx.platform_info().os;
            if crate::keys::matches_shortcut(
                &this.read(cx).state.ui_settings.shortcuts,
                "open_settings",
                ks,
                os,
            ) {
                this.update(cx, |this, cx| this.toggle_settings(cx));
                cx.stop_propagation();
                return;
            }
            if ks.key == "tab"
                && !(ks.modifiers.control
                    || ks.modifiers.alt
                    || ks.modifiers.platform
                    || ks.modifiers.function)
                && this.update(cx, |this, cx| {
                    this.step_modal_focus(ks.modifiers.shift, window, cx)
                        || (event.input_preference == gpui::InputPreference::KeyBindings
                            && this.step_mcp_inline_form_focus(
                                ks.modifiers.shift,
                                &event.context_stack,
                                window,
                                cx,
                            ))
                })
            {
                cx.stop_propagation();
                return;
            }
            if crate::keys::matches_dismiss_shortcut(
                &this.read(cx).state.ui_settings.shortcuts,
                ks,
                cx,
            ) && this.update(cx, |this, cx| this.dismiss_overlay_from_key(window, cx))
            {
                cx.stop_propagation();
                return;
            }
            if ks.key != "escape"
                && this.update(cx, |this, cx| {
                    !this.has_blocking_overlay() && this.model_menu_key(ks, window, cx)
                })
            {
                cx.stop_propagation();
            }
        }));

        // Clicked banners and `keel://` links: Keel to the front, on that chat.
        // Also the banner permission: look it up (asking, when banners are on
        // and macOS hasn't asked yet), and redraw when it changes.
        crate::platform_notify::init_native(state.ui_settings.notifications.banner);
        let mut requests = crate::platform_notify::ui_requests();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(request) = requests.recv().await {
                let done = this.update_in(cx, |this, window, cx| match request {
                    crate::platform_notify::UiRequest::OpenChat(chat_id) => {
                        this.open_from_banner(&chat_id, window, cx)
                    }
                    crate::platform_notify::UiRequest::Refresh => cx.notify(),
                });
                if done.is_err() {
                    break;
                }
            }
        })
        .detach();
        // Debug builds: commands from `ui-dev.sock`, run like the clicks they stand for.
        #[cfg(debug_assertions)]
        {
            let mut commands = crate::dev_control::commands();
            cx.spawn_in(window, async move |this, cx| {
                while let Some(command) = commands.recv().await {
                    let stream = command.line.strip_prefix("wheel_stream_frame ");
                    if let Some(arg) = command.line.strip_prefix("wheel_frame ").or(stream) {
                        let start = std::time::Instant::now();
                        // Dispatch outside the root borrow: the wheel listener
                        // may synchronously update the chat's follow state.
                        let Ok(list) = this.update_in(cx, |this, _, cx| {
                            if stream.is_some() && this.dev_live {
                                this.dev_stream_delta();
                                cx.notify();
                            }
                            this.transcript.list_state.clone()
                        }) else {
                            break;
                        };
                        let Ok(answer) = cx.update(|window, cx| {
                            dev::wheel_frame(&list, arg, stream.map(|_| start), window, cx)
                        }) else {
                            break;
                        };
                        let _ = command.reply.send(answer);
                        continue;
                    }
                    if let Some(arg) = command.line.strip_prefix("skills_wheel ") {
                        let Ok(dy) = arg.trim().parse::<f32>() else {
                            let _ = command.reply.send("expected a finite wheel delta".into());
                            continue;
                        };
                        if !dy.is_finite() {
                            let _ = command.reply.send("expected a finite wheel delta".into());
                            continue;
                        }
                        let Ok(handle) = this.update(cx, |this, _| {
                            (this.main_page() == crate::view::main_route::MainPage::Skills
                                && this.skills.view_mode == skills::SkillsViewMode::Installed
                                && this.skills.modal_skill.is_none()
                                && this.skills.modal_catalog.is_none())
                            .then(|| this.skills.installed_scroll.clone())
                        }) else {
                            break;
                        };
                        let Some(scroll) = handle else {
                            let _ = command
                                .reply
                                .send("skills Installed list is not open".into());
                            continue;
                        };
                        let dispatched = cx.update(|window, cx| {
                            let before = f32::from(scroll.offset().y);
                            let max = f32::from(scroll.max_offset().y);
                            window.dispatch_event(
                                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                                    position: scroll.bounds().center(),
                                    delta: gpui::ScrollDelta::Pixels(gpui::point(
                                        gpui::px(0.),
                                        gpui::px(dy),
                                    )),
                                    touch_phase: gpui::TouchPhase::Moved,
                                    ..Default::default()
                                }),
                                cx,
                            );
                            window.draw(cx).clear(cx);
                            serde_json::json!({
                                "before": before,
                                "after": f32::from(scroll.offset().y),
                                "max": max,
                            })
                            .to_string()
                        });
                        let Ok(answer) = dispatched else { break };
                        let _ = command.reply.send(answer);
                        continue;
                    }
                    if let Some(arg) = command.line.strip_prefix("browser_key ") {
                        let arg = arg.trim().to_string();
                        let focused_change = this.update_in(cx, |this, window, cx| {
                            if !this.browser.focus.is_focused(window) {
                                window.focus(&this.browser.focus, cx);
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        });
                        let Ok(focused_change) = focused_change else {
                            break;
                        };
                        if focused_change {
                            #[cfg(target_os = "macos")]
                            crate::dev_control::redraw();
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(25))
                                .await;
                        }
                        let dispatched = cx.update(|window, cx| {
                            let Ok(ks) =
                                gpui::Keystroke::parse_with_os(&arg, cx.platform_info().os)
                            else {
                                return format!("error: bad keystroke {arg:?}");
                            };
                            let handled = window.dispatch_keystroke(ks, cx);
                            format!("ok (handled={handled})")
                        });
                        let Ok(answer) = dispatched else { break };
                        let _ = command.reply.send(answer);
                        continue;
                    }
                    let answer = this.update_in(cx, |this, window, cx| {
                        this.dev_command(&command.line, window, cx)
                    });
                    let Ok(answer) = answer else { break };
                    let _ = command.reply.send(answer);
                }
            })
            .detach();
        }
        // `KEEL_TEST_NOTIFY=<chat id>` (or `latest`): post one banner shortly
        // after launch, to try the banner and its click.
        if let Ok(target) = std::env::var("KEEL_TEST_NOTIFY") {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
                let _ = this.update(cx, |this, _| {
                    let id = match target.as_str() {
                        "latest" | "" => this.state.step_chat(crate::state::AppState::now_ms(), 1),
                        id => Some(id.to_string()),
                    };
                    let title = id.as_ref().and_then(|id| this.state.chats.get(id)).map(|c| c.title.clone()).filter(|t| !t.is_empty());
                    let posted = crate::platform_notify::show_banner(
                        title.as_deref().unwrap_or("Keel"),
                        "Test notification: click to open this chat",
                        id.as_deref(),
                    );
                    let permission = crate::platform_notify::banner_permission();
                    tracing::info!(target: "keel_ui::notify", chat = ?id, ?permission, posted, "test banner");
                });
            })
            .detach();
        }
        if std::env::var_os("KEEL_DEMO_MODEL_LOADER").is_some() {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(3))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    // In memory only: the saved default harness is untouched.
                    if let Ok(harness) =
                        std::env::var("KEEL_DEMO_MODEL_LOADER").map(|v| v.trim().to_string())
                        && harness != "1"
                        && this.current_chat.is_none()
                    {
                        this.selected_harness = harness.clone();
                        this.ensure_models(harness, cx);
                    }
                    this.set_picker(Some(composer_view::Picker::Model), cx);
                    this.kick_motion(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        // `KEEL_TEST_CARD=permission|question|multi`: show a sample card in the
        // open chat shortly after launch (UI only: answering it reaches no run).
        let demo = std::env::var("KEEL_TEST_CARD")
            .ok()
            .or_else(|| std::env::var_os("KEEL_DEMO_PERMISSION").map(|_| "permission".to_string()));
        if let Some(kind) = demo {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
                // On the new-chat screen, open the newest chat first.
                let _ = this.update(cx, |this, cx| {
                    if this.current_chat.is_none() {
                        match this.state.ui_settings.open_tabs.first().cloned() {
                            Some(tab) => this.state.active_tab = Some(tab),
                            None => {
                                if let Some(id) = this.state.step_chat(crate::state::AppState::now_ms(), 1) {
                                    this.state.open_or_focus_tab(&id);
                                }
                            }
                        }
                        cx.notify();
                    }
                });
                cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                let _ = this.update(cx, |this, cx| {
                    let Some(chat) = this.current_chat.clone().or_else(|| this.state.active_tab.clone()) else {
                        tracing::info!(target: "keel_ui::approval", tabs = this.state.ui_settings.open_tabs.len(), "test card: no open chat");
                        return;
                    };
                    let q = crate::approval::sample_question(&kind);
                    this.question_panels.insert(chat.clone(), QuestionPanelState::new("test-card".into(), vec![q]));
                    this.focus_question = true;
                    tracing::info!(target: "keel_ui::approval", %chat, %kind, synced = this.current_chat.is_some(), "test card shown");
                    cx.notify();
                });
                // Exercise the return to the composer without sending an answer.
                cx.background_executor().timer(std::time::Duration::from_secs(8)).await;
                let _ = this.update(cx, |this, cx| {
                    let Some(chat) = this.current_chat.clone().or_else(|| this.state.active_tab.clone()) else { return };
                    let Some(panel) = this.question_panels.remove(&chat) else { return };
                    let Some(q) = panel.current_question().cloned() else { return };
                    let pick = q.options.iter().position(|o| o.role == keel_proto::OptionRole::AllowOnce).unwrap_or(0);
                    tracing::info!(target: "keel_ui::approval", "test card answered");
                    let chosen = crate::approval::permission_buttons(&q)
                        .iter()
                        .position(|button| button.option == pick)
                        .or(Some(pick));
                    this.begin_question_exit(chat, panel, chosen);
                    cx.notify();
                });
            })
            .detach();
        }
        // `KEEL_SIDEBAR_BENCH=n` (with `KEEL_FRAME_LOG`): toggle the sidebar n
        // times (even keeps it as it was), 1.5 s apart, to time the motion.
        if let Some(n) = std::env::var("KEEL_SIDEBAR_BENCH")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
        {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(3))
                    .await;
                // `KEEL_SIDEBAR_BENCH_CHAT`: time it over a chat, not the hero.
                if std::env::var_os("KEEL_SIDEBAR_BENCH_CHAT").is_some() {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(id) = this.state.step_chat(crate::state::AppState::now_ms(), 1)
                        {
                            this.close_pages();
                            this.finish_settings_exit(cx);
                            this.state.open_or_focus_tab(&id);
                            cx.notify();
                        }
                    });
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                for _ in 0..n {
                    if this.update(cx, |this, cx| this.toggle_sidebar(cx)).is_err() {
                        break;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1500))
                        .await;
                }
            })
            .detach();
        }
        let timer = crate::timer::SessionTimer::load(&state.data_dir);
        let projects = projects::Projects::load(&state.data_dir);
        let bots = bots::BotsUi::load(&state.data_dir);
        let transcript = TranscriptState::new(reduced);
        let dock_h: std::rc::Rc<std::cell::Cell<f32>> = Default::default();
        let hovered_row: std::rc::Rc<RowHover> = Default::default();
        let timeline_scroll_until: std::rc::Rc<std::cell::Cell<Option<std::time::Instant>>> =
            Default::default();
        let stick_flag = transcript.stick_flag();
        let glide_active = transcript.glide_active();
        let list_state = transcript.list_state.clone();
        let tokens = state.effective_tokens(matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        ));
        let on_jump_row: std::rc::Rc<dyn Fn(usize, &mut Window, &mut gpui::App)> =
            std::rc::Rc::new({
                let entity = cx.entity().downgrade();
                move |row_ix, _window, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        if this.timeline_view.read(cx).shown() {
                            this.transcript.scroll_to_row(row_ix);
                            cx.notify();
                        }
                    });
                }
            });
        let on_jump_latest: std::rc::Rc<dyn Fn(&mut Window, &mut gpui::App)> = std::rc::Rc::new({
            let entity = cx.entity().downgrade();
            move |_window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if this.timeline_view.read(cx).shown() {
                        this.transcript.on_own_send();
                        this.transcript.scroll_to_bottom();
                        cx.notify();
                    }
                });
            }
        });
        let timeline_view = cx.new(|_| {
            chat_timeline::ChatTimelineView::new(
                tokens,
                reduced,
                list_state,
                stick_flag.clone(),
                dock_h.clone(),
                timeline_scroll_until.clone(),
                on_jump_row,
                on_jump_latest,
            )
        });
        let timeline_id = timeline_view.entity_id();
        let on_wheel_sync: std::rc::Rc<dyn Fn(gpui::Pixels, &mut gpui::App)> = std::rc::Rc::new({
            let entity = cx.entity().downgrade();
            move |dy, cx| {
                let _ = entity.update(cx, |this, _| {
                    this.transcript.on_wheel(dy);
                });
            }
        });
        let sidebar_host = cx.entity().downgrade();
        let initial_tokens = state.effective_tokens(false);
        let sidebar_latched = std::rc::Rc::new(std::cell::Cell::new(false));
        let sidebar_view = cx.new(|_| {
            sidebar::SidebarView::new(sidebar_host, initial_tokens, sidebar_latched.clone())
        });
        let transcript_list = cx.new(|_| {
            transcript_list::TranscriptListView::new(
                hovered_row.clone(),
                timeline_id,
                timeline_scroll_until.clone(),
                stick_flag,
                glide_active,
                on_wheel_sync,
            )
        });
        let mut this = Self {
            state,
            client,
            transcript,
            current_chat: None,
            chat_gen: 0,
            chat_reveal: None,
            chat_stream: None,
            pending_events: HashMap::new(),
            messages: HashMap::new(),
            msg_order: Vec::new(),
            dirty: BTreeSet::new(),
            parse_in_flight: false,
            turn_chips: HashMap::new(),
            doc_views: HashMap::new(),
            turn_gen: 0,
            bot_messages_gen: 0,
            publish_queue: Vec::new(),
            publish_task: None,
            step_break: false,
            pending_first_message: None,
            composer,
            draft_save: None,
            frame_draft_tokens: HashMap::new(),
            prompt_suggestion: None,
            prompt_suggestion_at: None,
            suggestion_pill: Default::default(),
            suggestion_pill_clicked: false,
            suggestion_revision: 0,
            suggestion_key: None,
            suggestion_task: None,
            composer_placeholder: "Reply, @file, or /command…".to_string(),
            todo_state: Default::default(),
            summary_hover: Default::default(),
            question_panels: HashMap::new(),
            question_input,
            focus_question: false,
            question_exit: None,
            question_dock: Default::default(),
            question_resolved: Default::default(),
            mr_merges: HashMap::new(),
            mr_fetches: HashMap::new(),
            mr_auto_hydrated: HashSet::new(),
            armed_runs: Default::default(),
            subagents: BTreeMap::new(),
            subagent_stops: HashSet::new(),
            subagents_gen: 0,
            subagent_open: None,
            subagent_drill: None,
            subagent_pill_anim: None,
            subagent_pill_count: 0,
            subagent_caps: keel_proto::SubagentCaps::default(),
            rename_input,
            chat_title_input,
            renaming_chat: None,
            chat_title_anim: None,
            show_chat_menu: false,
            chat_menu_anchor: Default::default(),
            focus_handle: cx.focus_handle(),
            input_style_for: None,
            harnesses: Vec::new(),
            models: HashMap::new(),
            models_loading: HashSet::new(),
            models_ready_at: HashMap::new(),
            // `KEEL_DEMO_MODEL_LOADER=1` holds the skeleton; `=<harness id>`
            // (e.g. `claude_code`) opens that harness's real rows instead.
            demo_model_loader: std::env::var("KEEL_DEMO_MODEL_LOADER").is_ok_and(|v| v == "1"),
            models_error: HashMap::new(),
            selected_harness: String::new(),
            selected_model: String::new(),
            selected_effort: String::new(),
            selected_permission: Default::default(),
            plan_mode_draft: false,
            plan_cards: HashMap::new(),
            plan_approval_modes: HashMap::new(),
            plan_panel: plan_panel::PlanPanelState::default(),
            plan_revising_row: None,
            dev_plan_lock: false,
            show_permission_menu: false,
            permission_prev: Default::default(),
            permission_roll: 0,
            model_chip_w: Default::default(),
            effort_chip_w: Default::default(),
            permission_chip_w: Default::default(),
            composer_picker: None,
            model_prev_provider: None,
            model_prev: String::new(),
            model_roll: 0,
            model_roll_up: true,
            effort_prev: String::new(),
            effort_roll: 0,
            effort_roll_up: true,
            branch_chip_w: None,
            composer_h: None,
            composer_natural: Default::default(),
            composer_h_hero: false,
            composer_line_h: 0.,
            composer_fit: Default::default(),
            composer_fit_known: false,
            composer_fit_at: None,
            composer_panel_w: Default::default(),
            composer_ctrl_w: Default::default(),
            branch_label: crate::motion::RollingLabel::default(),
            branch_label_w: 0.,
            branch_prev_w: 0.,
            show_projects_menu: false,
            project_select_mode: false,
            selected_projects: Vec::new(),
            project_select_mode_gen: 0,
            project_select_leaving: None,
            confirming_delete_projects: None,
            delete_projects_confirm_gen: 0,
            delete_projects_confirm_leaving: None,
            confirm: Default::default(),
            project_modal_open: false,
            project_modal_leaving: None,
            project_modal_gen: 0,
            os_reduced_motion: os_reduced,
            #[cfg(debug_assertions)]
            dev_motion_override: dev_motion::MotionOverride::default(),
            resizing_sidebar: false,
            row_order: HashMap::new(),
            row_order_filter: None,
            row_glide: HashMap::new(),
            row_enter: HashMap::new(),
            sidebar_folds: HashMap::new(),
            sidebar_chat_menu: None,
            sidebar_chat_menu_last: None,
            sidebar_search_open: false,
            sidebar_search_trigger: cx.focus_handle().tab_stop(true),
            sidebar_compact: true,
            sidebar_plus_menu: false,
            peek_motion: None,
            timeline_view,
            timeline_sync_key: None,
            timeline_scroll_until,
            sidebar_view,
            sidebar_latched,
            sidebar_sync_key: None,
            transcript_list,
            transcript_sync_key: None,
            mr_hydrated_for: None,
            composer_was_empty: true,
            composer_was_blank: true,
            last_sent_prompt: None,
            pending_composer_restore: None,
            awaiting_first_output: false,
            loader_verbs: &["Thinking"],
            model_retries: Default::default(),
            loader_seed: (std::time::Instant::now(), 0),
            step_line: None,
            tool_lines: HashMap::new(),
            dev_live: false,
            dev_step: None,
            loader_row: None,
            loader_at: None,
            row_motion_once: false,
            loader_exit: None,
            activity_tail: Default::default(),
            empty_activity_tail: Default::default(),
            loader_bot: None,
            bot_loader_presence: crate::motion::Presence::hidden().with_durations(
                std::time::Duration::from_millis(170),
                std::time::Duration::from_millis(140),
            ),
            bot_loader_reply: None,
            pending_target_bots: HashMap::new(),
            submitted_sends: HashMap::new(),
            queued_sends: Default::default(),
            queue_card: main_pane::QueueCard::new(),
            streaming_turns: HashSet::new(),
            stopped_replies: HashMap::new(),
            tail_len: 0,
            sidebar_anim: None,
            frame_now: Default::default(),
            geo_trace: Default::default(),
            dev_redraw: None,
            projects,
            bots,
            automations: Default::default(),
            sidebar_from: 0.,
            right_panel_anim: None,
            right_panel_from: 0.,
            frame_probe: Default::default(),
            main_page: Default::default(),
            rendered_route: Default::default(),
            hero_exit: None,
            hero_gen: 0,
            hero_panel: Default::default(),
            model_chip_bounds: Default::default(),
            picker_chip_bounds: Default::default(),
            permission_chip_bounds: Default::default(),
            dock_h,
            tail_dock_h: 0.,
            hero_title: Default::default(),
            dock_slot: Default::default(),
            hero_from: None,
            creating_chat: false,
            sidebar_peek: false,
            peek_closing: false,
            peek_close: None,
            peek_gen: 0,
            settings_surface: Default::default(),
            last_settings_toggle: None,
            modal_focus: Default::default(),
            settings_gen: 0,
            settings_tab: settings::SettingsTab::General,
            settings_tab_gen: 0,
            settings_tab_at: None,
            settings_tab_forward: true,
            settings_detail_scroll: gpui::ScrollHandle::default(),
            page_from: Default::default(),
            page_at: None,
            harness_status: None,
            external_agents_refreshing: false,
            expanded_agent_tools: None,
            sign_in: None,
            auth_landed: None,
            api_key_input,
            api_key_edit: None,
            api_key_closing: None,
            account_confirm: None,
            account_confirm_gen: 0,
            account_state_seq: HashMap::new(),
            account_busy: None,
            custom: Default::default(),
            custom_name_input,
            custom_url_input,
            custom_key_input,
            custom_models_input,
            mcp: Default::default(),
            mcp_name_input,
            mcp_command_input,
            mcp_args_input,
            mcp_url_input,
            mcp_env_input,
            mcp_headers_input,
            mcp_filter,
            mcp_secret_inputs,
            browser_sites,
            browser_sites_synced: false,
            dotify: Default::default(),
            dotify_token,
            dotify_search,
            dotify_desc,
            switch_gen: 0,
            skills: skills::SkillsPage::default(),
            skills_filter,
            shortcuts_filter,
            shortcut_recording: None,
            shortcut_reset_confirm: None,
            sidebar_history: sidebar::SidebarHistory::default(),
            chats_filter,
            chat_list_scroll: gpui::ScrollHandle::new(),
            bots_filter,
            dm_history: None,
            dm_find: None,
            dm_find_fx: crate::motion::find_bar_presence(),
            dm_find_gen: 0,
            dm_shared_motion: None,
            memory: settings::MemoryPage::default(),
            updates: updates::UpdateUi::default(),
            memory_desc,
            memory_body,
            mention: None,
            mention_shown: None,
            mention_gen: 0,
            mention_leaving: None,
            mention_leave_gen: 0,
            folder_paths: HashMap::new(),
            commands: HashMap::new(),
            commands_loading: HashSet::new(),
            folder_paths_loading: HashSet::new(),
            zoom_toast: None,
            zoom_toast_task: None,
            select_mode: false,
            selected_chats: Vec::new(),
            select_anchor: None,
            confirming_delete_chats: None,
            delete_confirm_gen: 0,
            delete_confirm_leaving: None,
            delete_space_gen: 0,
            delete_space_leaving: None,
            select_mode_gen: 0,
            select_leaving: None,
            rows_exiting: Vec::new(),
            rows_exit_gen: 0,
            fullscreen: false,
            issue_repo: None,
            repo_projects: None,
            repo_projects_loading: false,
            repo_issues: None,
            picker_filter,
            picker_query: String::new(),
            picker_filter_task: None,
            model_menu: Default::default(),
            provider_usage: Default::default(),
            menus_open: HashSet::new(),
            menus_leaving: HashMap::new(),
            menu_leave_gen: 0,
            picker_chevron_gen: [0; 4],
            menus_cut: false,
            menus_cut_now: false,
            branches_loading: false,
            branches_fresh: false,
            branch_fetch_gen: 0,
            branch_cache: HashMap::new(),
            branch_prefetching: HashSet::new(),
            create_error: None,
            restore_draft: None,
            pending_refs: Vec::new(),
            focus_composer_pending: false,
            refs_leaving: HashMap::new(),
            refs_gen: 0,
            chip_widths: Default::default(),
            fold_toggles: HashMap::new(),
            fold_gen: 0,
            expanded_tools: HashSet::new(),
            open_lines_cache: None,
            expand_steps: false,
            clock_epoch: std::time::Instant::now(),
            motion_ticker: None,
            copied: None,
            hovered_row,
            pending_images: Vec::new(),
            attaching: 0,
            draft_project: None,
            project_prompts: HashMap::new(),
            reference_drafts: HashMap::new(),
            image_drafts: HashMap::new(),
            image_jobs: HashMap::new(),
            images_leaving: Vec::new(),
            images_gen: 0,
            images_folding: Vec::new(),
            images_row_gen: 0,
            lightbox: None,
            lightbox_fx: crate::motion::Presence::hidden().with_durations(
                std::time::Duration::from_millis(220),
                std::time::Duration::from_millis(150),
            ),
            diagram_menu: None,
            diagram_menu_exit: None,
            diagram_menu_exit_gen: 0,
            bubble_menu: None,
            bubble_copy_focus: cx.focus_handle().tab_stop(true),
            reply_draft: None,
            reply_snapshot: None,
            reply_presence: crate::motion::Presence::hidden()
                .with_durations(crate::motion::BASE, crate::motion::FAST),
            diagram_menu_ix: 0,
            diagram_menu_keyboard: false,
            terminal: terminal_panel::TerminalPanel::new(cx.focus_handle()),
            browser,
            files,
            right_panel: right_panel::RightPanel::new(cx.focus_handle()),
            teammate_artifacts: Default::default(),
            sidechats: Default::default(),
            composer_slot: Default::default(),
            composer_max: Default::default(),
            status_message: None,
            notice_gen: 0,
            notice_leaving: false,
            notice_hold: None,
            notice_exit: None,
            timer,
            timer_ui: Default::default(),
            menu_dismissed: None,
            unread: Default::default(),
            dock_label: None,
            sound_gate: Default::default(),
            window_active: true,
            show_sound_menu: false,
            sound_menu_scroll_y: None,
            system_sounds: Vec::new(),
            sound_preview_epoch: 0,
            sound_preview: None,
            import_error: None,
            app_refresh: None,
            app_refresh_gen: 0,
            _subscriptions: subscriptions,
        };
        this.start_registry_subscription(cx);
        this.load_harnesses(cx);
        // A timer left running keeps counting (wall clock) and ticking.
        this.ensure_timer_tick(cx);
        this.dotify_boot(cx);
        this.dotify_dev_hooks(cx);
        this.updates_boot(cx);
        // Typing works the moment the window opens.
        this.composer.update(cx, |s, cx| s.focus(window, cx));
        this
    }

    /// A thumbnail's ×: the last one closes the row with it; any other
    /// folds its width away in place, its neighbours sliding over.
    pub(super) fn remove_image(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(ix) = self
            .pending_images
            .iter()
            .position(|p| p.attachment.id == id)
        else {
            return;
        };
        let image = self.pending_images.remove(ix);
        let slot = ix + self.preparing_image_tiles().iter()
            .filter(|(id, at, _)| (*at, *id) < (image.visual.queued_at, image.visual.id)).count();
        if self.pending_images.is_empty() && self.attaching == 0 {
            self.close_images_row(vec![image], cx);
        } else if !self.reduced() {
            self.images_gen += 1;
            let n = self.images_gen;
            self.images_folding.push((slot, image, n));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::SLOW + Duration::from_millis(20))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.images_folding.retain(|f| f.2 != n);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// When the last image left (`gone`, the thumbnails to fold away with
    /// the row), the row closes, then lets them go.
    fn close_images_row(&mut self, gone: Vec<PendingImage>, cx: &mut Context<Self>) {
        if !self.pending_images.is_empty() || self.attaching > 0 || gone.is_empty() {
            return;
        }
        self.images_leaving = gone;
        self.images_folding.clear();
        self.images_gen += 1;
        let n = self.images_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::SLOW + Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.images_gen == n {
                    this.images_leaving.clear();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn pick_images(&mut self, cx: &mut Context<Self>) {
        let owner = self.current_chat.clone();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |this, cx| {
                    if this.current_chat != owner || this.state.active_tab != owner {
                        this.report("Not attached", "The chat changed while the file picker was open. Choose the image again.");
                        cx.notify();
                    } else {
                        this.attach_paths(paths,cx);
                    }
                });
            }
        })
        .detach();
    }

    /// Reduced motion as currently in effect (OS value or the menu override).
    /// A docked sidebar open/close is in motion (never under reduced motion).
    pub(super) fn sidebar_toggling(&self) -> bool {
        !self.reduced()
            && self
                .sidebar_anim
                .is_some_and(|(at, _)| self.slide_elapsed(at) < self.sidebar_duration())
    }

    /// The sheet beat for the current toggle: the open travels a little
    /// longer than the close; a turnaround mid-slide, over less distance,
    /// takes less of it.
    pub(super) fn sidebar_duration(&self) -> std::time::Duration {
        let full = if self.state.ui_settings.sidebar_collapsed {
            crate::motion::SHEET_CLOSE
        } else {
            crate::motion::SHEET_OPEN
        };
        full.mul_f32(0.4 + 0.6 * (self.sidebar_target() - self.sidebar_from).abs())
    }

    pub(super) fn sidebar_target(&self) -> f32 {
        if self.state.ui_settings.sidebar_collapsed {
            0.
        } else {
            1.
        }
    }

    /// Time since a slide started, on this frame's clock (`frame_now`).
    pub(super) fn slide_elapsed(&self, at: std::time::Instant) -> std::time::Duration {
        self.frame_now
            .get()
            .map_or_else(|| at.elapsed(), |now| now.saturating_duration_since(at))
    }

    /// How open the sliding sidebar is right now.
    pub(super) fn sidebar_open_now(&self) -> f32 {
        if !self.sidebar_toggling() {
            return self.sidebar_target();
        }
        self.sidebar_from + (self.sidebar_target() - self.sidebar_from) * self.sidebar_progress()
    }

    /// The current sidebar slide's eased progress (0 start, 1 landed).
    fn sidebar_progress(&self) -> f32 {
        let Some((at, _)) = self.sidebar_anim.filter(|_| !self.reduced()) else {
            return 1.;
        };
        let t =
            (self.slide_elapsed(at).as_secs_f32() / self.sidebar_duration().as_secs_f32()).min(1.);
        crate::motion::glide_curve(t)
    }

    /// Whether the unified right side panel is currently open and allowed.
    pub(super) fn right_panel_open(&self) -> bool {
        self.right_panel_surface_allowed() && self.right_panel.open
    }

    /// Target open fraction for the right side panel (0.0 or 1.0).
    pub(super) fn right_panel_target(&self) -> f32 {
        if self.right_panel_open() { 1. } else { 0. }
    }

    /// The duration for the right panel animation, scaling with distance if reversed mid-flight.
    /// Opening uses [`crate::motion::PANEL_OPEN`] (260 ms) and closing uses
    /// [`crate::motion::PANEL_CLOSE`] (200 ms), shorter than the open.
    pub(super) fn right_panel_duration(&self) -> std::time::Duration {
        let base = if self.right_panel_target() >= self.right_panel_from {
            crate::motion::PANEL_OPEN
        } else {
            crate::motion::PANEL_CLOSE
        };
        base.mul_f32(0.4 + 0.6 * (self.right_panel_target() - self.right_panel_from).abs())
    }

    /// Whether the right side panel is currently animating open or shut.
    pub(super) fn right_panel_toggling(&self) -> bool {
        !self.reduced()
            && self
                .right_panel_anim
                .is_some_and(|(at, _)| self.slide_elapsed(at) < self.right_panel_duration())
    }

    /// How open the right side panel is right now (0.0 to 1.0).
    pub(super) fn right_panel_open_now(&self) -> f32 {
        if self.reduced() {
            return self.right_panel_target();
        }
        let Some((at, _)) = self.right_panel_anim else {
            return self.right_panel_target();
        };
        let dur = self.right_panel_duration();
        let elapsed = self.slide_elapsed(at);
        if elapsed >= dur {
            return self.right_panel_target();
        }
        let t = (elapsed.as_secs_f32() / dur.as_secs_f32()).min(1.);
        self.right_panel_from
            + (self.right_panel_target() - self.right_panel_from) * crate::motion::drawer_curve(t)
    }

    /// Called right before toggling any right side panel to capture the starting position.
    pub(super) fn update_right_panel_anim(&mut self) {
        let open_now = if self.right_panel_toggling() {
            self.right_panel_open_now()
        } else if self.right_panel_open() {
            1.
        } else {
            0.
        };
        self.right_panel_from = open_now;
        let next = self.right_panel_anim.map_or(1, |(_, n)| n + 1);
        self.right_panel_anim = Some((std::time::Instant::now(), next));
    }

    /// Trigger right panel entrance or exit animation on session/hero transition.
    pub(super) fn sync_right_panel_hero_transition(&mut self, hero: bool) {
        if !self.right_panel.open || self.reduced() {
            return;
        }
        let from = if hero {
            // Exiting chat to hero: panel glides from current open fraction to 0.0.
            if self.right_panel_toggling() {
                self.right_panel_open_now()
            } else {
                1.0
            }
        } else {
            // Entering chat from hero: panel glides from 0.0 to 1.0.
            if self.right_panel_toggling() {
                self.right_panel_open_now()
            } else {
                0.0
            }
        };
        self.right_panel.mark_tabs_settled();
        self.right_panel_from = from;
        let now = std::time::Instant::now();
        let next = self.right_panel_anim.map_or(1, |(_, n)| n + 1);
        self.right_panel_anim = Some((now, next));
    }

    /// The reading column's max width.
    pub(super) fn column_max(&self) -> gpui::Pixels {
        crate::style::TRANSCRIPT_MAX_WIDTH
    }

    fn effective_reduced_motion(&self) -> bool {
        let reduced = self.state.effective_reduced_motion(self.os_reduced_motion);
        #[cfg(debug_assertions)]
        let reduced = self.dev_motion_override.effective(reduced);
        reduced
    }

    fn sync_effective_reduced_motion(&mut self, cx: &mut Context<Self>) {
        let reduced = self.effective_reduced_motion();
        let was_reduced = self.reduced();
        if reduced != was_reduced {
            self.cut_other_reduced_motion_modal_tails();
            Lightbox::settle_motion(
                &mut self.lightbox,
                &mut self.lightbox_fx,
                std::time::Instant::now(),
            );
        }
        overlay_routing::cut_settings_automation_tails(
            was_reduced,
            reduced,
            &mut self.settings_surface,
            &mut self.memory.modal_leaving,
            &mut self.automations.draft_leaving,
            &mut self.automations.memory_leaving,
        );
        self.transcript.reduced_motion = reduced;
        cx.set_reduce_motion(reduced);
    }

    fn reduced(&self) -> bool {
        self.transcript.reduced_motion
    }

    /// Left inset that clears the traffic lights, or a plain margin in fullscreen.
    fn traffic_lights_inset(&self) -> gpui::Pixels {
        if self.fullscreen {
            gpui::px(8.)
        } else {
            crate::style::TRAFFIC_LIGHTS_WIDTH
        }
    }

    /// Zoom the whole UI. Every fixed size reads the factor on the next
    /// render; the transcript's cached row heights are thrown away.
    pub(super) fn set_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        crate::style::set_zoom(factor);
        let factor = crate::style::zoom();
        self.state.ui_settings.zoom = ((factor - 1.0).abs() > 0.001).then_some(factor);
        self.state.save_settings();
        self.transcript.height_memo.clear();
        self.transcript.list_state.remeasure();
        self.input_style_for = None;
        // Show the level; each change restarts the pill's fade and timer.
        let generation = self.zoom_toast.map_or(1, |(n, _)| n + 1);
        self.zoom_toast = Some((generation, self.zoom_toast.is_some()));
        self.zoom_toast_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(ZOOM_TOAST + Duration::from_millis(50))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.zoom_toast.is_some_and(|(n, _)| n == generation) {
                    this.zoom_toast = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// ⌘R: non-blocking in-place refresh of the app state (registry, active
    /// chat stream, git stats, right-panel files, and harnesses) paired with a
    /// hairline top-edge sweep.
    pub(super) fn refresh_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.app_refresh_gen = self.app_refresh_gen.wrapping_add(1);
        let seq = self.app_refresh_gen;
        self.app_refresh = Some((std::time::Instant::now(), seq));

        if let Some(client) = self.client.clone() {
            cx.spawn(async move |_, _| {
                if let Err(err) = client.subscribe_registry().await {
                    tracing::warn!("refresh subscribe_registry failed: {err}");
                }
            })
            .detach();
        }

        if let Some(chat_id) = self.current_chat.clone() {
            self.transcript.height_memo.clear();
            self.transcript.list_state.remeasure();
            self.transcript_sync_key = None;
            self.mr_hydrated_for = None;
            self.mr_auto_hydrated.clear();
            self.subscribe_chat(chat_id.clone(), cx);
            self.fetch_subagent_caps(chat_id, cx);
            self.refresh_git_stats(cx);
        }

        self.load_harnesses(cx);
        if self.settings_surface.is_open() {
            self.load_skills(cx);
        }

        self.files_refresh_all(cx);

        window.refresh();
        cx.notify();
    }

    /// Open or close the sidebar; the render animates the width.
    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_peek = false;
        self.peek_closing = false;
        self.peek_motion = None;
        self.sidebar_chat_menu = None;
        self.peek_close = None;
        let open_now = if self.sidebar_toggling() {
            self.sidebar_open_now()
        } else if self.state.ui_settings.sidebar_collapsed {
            0.
        } else {
            1.
        };
        self.sidebar_from = open_now;
        self.state.toggle_sidebar();
        let next = self.sidebar_anim.map_or(1, |(_, n)| n + 1);
        self.sidebar_anim = Some((std::time::Instant::now(), next));
        // One render after the sheet drops the animating shell (and, on
        // collapse, the zero-width clip).
        let settle = self.sidebar_duration();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(settle + std::time::Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |_, cx| {
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Close-by-outside-click bookkeeping for toggle triggers.
    /// Where the menu `key` is this frame: `None` hidden, `Some(None)` open,
    /// `Some(Some(n))` playing exit `n`. Read against last frame, so a close
    /// from a pointer or a pick plays the exit. Escape and Reduce Motion cut.
    fn menu_phase(
        &mut self,
        key: impl Into<SharedString>,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Option<Option<u64>> {
        let key = key.into();
        if open {
            self.menus_leaving.remove(&key);
            self.menus_open.insert(key);
            return Some(None);
        }
        if self.menus_cut_now || self.reduced() {
            // Also discard any exit already in flight when Reduce Motion changes.
            self.menus_open.remove(&key);
            self.menus_leaving.remove(&key);
            return None;
        }
        if self.menus_open.remove(&key) {
            self.menu_leave_gen += 1;
            let n = self.menu_leave_gen;
            self.menus_leaving.insert(key.clone(), n);
            let k = key.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::POPOVER_OUT + Duration::from_millis(20))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.menus_leaving.get(&k) == Some(&n) {
                        this.menus_leaving.remove(&k);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.menus_leaving.get(&key).map(|n| Some(*n))
    }

    pub(super) fn note_menu_dismissed(&mut self, menu: &'static str) {
        self.menu_dismissed = Some(menu);
    }

    /// The click can be the release of the press that just closed this menu.
    /// Never let a timer suppress a later, independent click.
    pub(super) fn menu_just_dismissed(&mut self, menu: &'static str) -> bool {
        self.menu_dismissed.take() == Some(menu)
    }

    pub(super) fn clear_menu_click_handoff(&mut self) {
        self.menu_dismissed = None;
    }

    /// Paint at the start of the root. GPUI dispatches capture forwards and
    /// bubble backwards, so start a fresh gesture before outside-click
    /// listeners and clear it after the trigger's click on mouse-up. The
    /// window listener deliberately does not depend on a root hitbox.
    pub(super) fn menu_click_lifecycle(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        gpui::canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let on_down = view.clone();
                window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = on_down.update(cx, |view, _| view.clear_menu_click_handoff());
                    }
                });
                let on_up = view.clone();
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Bubble {
                        let _ = on_up.update(cx, |view, _| view.clear_menu_click_handoff());
                    }
                });
            },
        )
        .absolute()
        .w_0()
        .h_0()
    }

    fn report<E: std::fmt::Display>(&mut self, what: &str, err: E) {
        tracing::warn!("{what}: {err}");
        self.stage_notice(format!("{what}: {err}"));
    }

    fn stage_notice(&mut self, message: String) {
        // The same error again (a retry loop) keeps the toast still.
        if self.notice_leaving || self.status_message.as_ref() != Some(&message) {
            self.notice_gen += 1;
            self.notice_leaving = false;
            self.notice_exit = None;
        }
        self.status_message = Some(message);
    }

    /// Play the toast's exit, then drop it.
    pub(super) fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        if self.status_message.is_none() || self.notice_leaving {
            return;
        }
        if self.reduced() {
            self.status_message = None;
            self.notice_hold = None;
            self.notice_exit = None;
            self.notice_leaving = false;
            cx.notify();
            return;
        }
        self.notice_leaving = true;
        let generation = self.notice_gen;
        self.notice_exit = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::NOTICE_OUT + Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.notice_gen == generation && this.notice_leaving {
                    this.status_message = None;
                    this.notice_leaving = false;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    // ── Active chat & subscription ──────────────────────────────────────

    fn draft_owner(&self) -> Option<String> {
        self.draft_project.as_ref().map(|id| format!("project:{id}"))
            .or_else(|| self.current_chat.clone())
    }

    /// Make the transcript, composer draft, pickers and subscription follow
    /// `state.active_tab`. Called at the top of every render, so every path
    /// that changes the active tab (sidebar, tab strip, close, new session,
    /// startup restore, space deletion) goes through here.
    fn sync_active_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.restore_draft.take()
            && self.current_chat.is_none()
            && self.composer.read(cx).value().trim().is_empty()
        {
            self.composer
                .update(cx, |s, cx| s.set_value(text, window, cx));
        }
        if let Some(active) = self.state.active_tab.clone()
            && !self.state.ui_settings.open_tabs.contains(&active)
        {
            self.state.active_tab = self.state.ui_settings.open_tabs.first().cloned();
        }
        let want = self.state.active_tab.clone();
        // GPUI dispatches focus loss after rendering; settle the outgoing
        // board before that same render can drop its editor.
        self.finish_design_board_switch(want.as_deref(), window, cx);
        let artifact_owner = want.as_ref().filter(|id| self.bots.store.is_bot_chat(id)).cloned();
        self.sync_teammate_artifacts(artifact_owner, window, cx);
        let next_project = self.projects.home.clone().filter(|_| want.is_none());
        if want == self.current_chat && next_project == self.draft_project {
            return;
        }
        if let Some(old) = self.current_chat.as_deref() {
            self.sidebar_history.remember_position(
                old,
                self.bots.store.is_bot_chat(old),
                &mut self.transcript,
            );
        }
        // A teammate participating in a shared session leaves it in Chats.
        let owner = want
            .as_deref()
            .and_then(|id| self.bots.store.by_chat_id(id));
        self.sidebar_history
            .visit(want.as_deref(), owner.map(|bot| bot.id.as_str()));
        if let Some(id) = &self.draft_project {
            let prompt = self.composer.read(cx).content();
            if prompt.text().is_empty() {
                self.project_prompts.remove(id);
            } else {
                self.project_prompts.insert(id.clone(), prompt);
            }
        } else if (owner.is_some() || next_project.is_some()) && self.current_chat.is_none() {
            self.sidebar_history.new_chat_draft = Some(self.composer.read(cx).content());
        }

        let outgoing = self.draft_owner();
        let refs: Vec<_> = self.live_refs().cloned().collect();
        if !refs.is_empty() {
            self.reference_drafts.insert(outgoing.clone(), refs);
        }
        self.refs_leaving.clear();
        // Images belong to the draft (including the new-session draft), not the window.
        // In-flight operations publish to the same owner even if it is no longer visible.
        if !self.pending_images.is_empty() {
            self.image_drafts.insert(outgoing, std::mem::take(&mut self.pending_images));
        }
        self.images_leaving.clear();
        self.images_folding.clear();
        // Persist the outgoing chat's draft right away.
        if let Some(old) = self.current_chat.take() {
            let draft = self.composer.read(cx).content();
            self.state.set_draft(&old, draft.text().as_str());
            if frame_mentions::has_frames(&draft) {
                self.frame_draft_tokens.insert(old, draft);
            } else {
                self.frame_draft_tokens.remove(&old);
            }
        }
        self.draft_save = None;
        self.mention = None;

        self.dm_history = None;
        self.dm_find = None;
        self.dm_find_fx.cut();
        self.current_chat = want.clone();
        self.draft_project = next_project;
        let incoming = self.draft_owner();
        self.pending_refs = self.reference_drafts.remove(&incoming).unwrap_or_default();
        self.pending_images = self.image_drafts.remove(&incoming).unwrap_or_default();
        self.refresh_attaching();
        if self.settings_surface.is_open() {
            self.load_skills(cx);
        }
        self.mark_current_read(cx);
        self.chat_gen += 1;
        // Rows land over a few frames and the list only finds the end after
        // measuring them: hidden until then, so a switch never shows the top
        // of the chat and then jumps. A fresh chat has nothing to load.
        self.chat_reveal = want
            .as_ref()
            .and_then(|id| self.state.chats.get(id))
            .is_some_and(|chat| chat.last_message_at != 0)
            .then_some(None);
        if let (Some(stream), Some(client)) = (self.chat_stream.take(), self.client.clone()) {
            cx.spawn(async move |_, _| {
                let _ = client.unsubscribe_chat(&stream).await;
            })
            .detach();
        }
        self.pending_events.clear();
        self.messages.clear();
        self.submitted_sends.clear();
        self.queued_sends = Default::default();
        self.queue_card.cut();
        self.todo_state.reset();
        // Live wording belongs to the active chat, just like its step line.
        self.loader_verbs = &["Thinking"];
        self.loader_seed = (std::time::Instant::now(), 0);
        self.model_retries.clear();
        self.step_line = None;
        self.tool_lines.clear();
        self.msg_order.clear();
        self.dirty.clear();
        self.turn_chips.clear();
        self.doc_views.clear();
        self.publish_queue.clear();
        self.publish_task = None;
        self.streaming_turns.clear();
        self.stopped_replies.clear();
        self.step_break = false;
        self.transcript.clear();
        self.hovered_row.clear();
        self.timeline_view.update(cx, |v, _| v.cut());
        self.timeline_sync_key = None;
        self.transcript_sync_key = None;
        self.mr_hydrated_for = None;
        self.timeline_scroll_until.set(None);
        self.awaiting_first_output = false;
        self.loader_row = None;
        self.loader_at = None;
        self.loader_exit = None;
        self.activity_tail = Default::default();
        self.empty_activity_tail = Default::default();
        self.loader_bot = None;
        self.bot_loader_presence.cut();
        self.bot_loader_reply = None;
        self.bubble_menu = None;
        self.reply_draft = None;
        self.reply_snapshot = None;
        self.reply_presence.cut();
        self.invalidate_suggestion();
        self.subagents.clear();
        self.subagent_stops.clear();
        self.subagents_gen = self.subagents_gen.wrapping_add(1);
        self.subagent_open = None;
        self.subagent_drill = None;
        self.subagent_pill_anim = None;
        self.subagent_pill_count = 0;
        self.subagent_caps = keel_proto::SubagentCaps::default();
        self.renaming_chat = None;
        self.show_chat_menu = false;

        let draft = want
            .as_deref()
            .map(|id| {
                frame_mentions::restore(
                    id,
                    self.state.draft(id),
                    self.frame_draft_tokens.remove(id),
                )
            })
            .or_else(|| match &self.draft_project {
                Some(id) => self.project_prompts.remove(id),
                None => self.sidebar_history.new_chat_draft.take(),
            })
            .unwrap_or_else(|| gpui_base::input::InputContent::new(""));
        let full_design = self.design_chat_full_view();
        self.composer.update(cx, |s, cx| {
            s.set_value(draft, window, cx);
            if !full_design {
                s.focus(window, cx);
            }
        });
        if full_design {
            // Switching boards keeps the canvas as the first focus target.
            if let Some(editor) = self.design_editor(window, cx) {
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
        }
        {
            let value = self.composer.read(cx).value();
            self.composer_was_empty = value.is_empty();
            self.composer_was_blank = value.trim().is_empty();
        }

        let Some(chat_id) = want else {
            if self.selected_harness_is_external() {
                self.selected_permission = keel_proto::PermissionMode::Ask;
                self.selected_harness = HarnessOption::default_id(&self.harnesses).unwrap_or_default();
                self.selected_model.clear();
                self.selected_effort.clear();
            }
            self.apply_harness_prefs();
            return;
        };
        if let Some(chat) = self.state.chats.get(&chat_id).cloned() {
            self.adopt_chat_options(&chat, cx);
        }
        self.focus_question = self.question_panels.contains_key(&chat_id);
        self.subscribe_chat(chat_id.clone(), cx);
        self.fetch_subagent_caps(chat_id.clone(), cx);
        self.ensure_git_stats(cx);

        if let Some((pending_chat, text, target_bot, images)) = self.pending_first_message.take() {
            if pending_chat == chat_id {
                self.send_chat_text(&chat_id, text, ChatSendSource::Explicit(images), target_bot, Vec::new(), cx);
            } else {
                self.pending_first_message = Some((pending_chat, text, target_bot, images));
            }
        }
    }

    /// Pickers follow the active chat when its options are known.
    fn adopt_chat_options(&mut self, chat: &ChatItem, cx: &mut Context<Self>) {
        let switching_harness = !chat.harness.is_empty() && chat.harness != self.selected_harness;
        if !chat.harness.is_empty() {
            self.selected_harness = chat.harness.clone();
            self.ensure_models(chat.harness.clone(), cx);
        }
        if self.selected_harness_is_external() {
            self.selected_model = chat.model.clone();
            self.selected_effort = chat.reasoning.clone();
            self.selected_permission = keel_proto::PermissionMode::parse(&chat.permission);
            self.restore_cached_acp_detail(cx);
            return;
        }
        if !chat.model.is_empty() {
            self.selected_model = chat.model.clone();
        } else if switching_harness && self.bots.store.by_chat_id(&chat.id).is_some() {
            self.selected_model.clear();
            self.selected_effort.clear();
            self.apply_harness_prefs();
            if self.selected_model.is_empty()
                && let Some(list) = self.models.get(&self.selected_harness)
            {
                self.selected_model = list.initial_model();
            }
        }
        // An older row has no reasoning field. Leave the chip alone rather
        // than treating that absence as the harness default.
        if chat.reasoning_known {
            self.selected_effort = chat.reasoning.clone();
            // A session saved on the retired poteto effort: map it now if the
            // models are in (else `ensure_models` does when they arrive).
            if let Some(list) = self.models.get(&self.selected_harness) {
                self.selected_effort =
                    list.coerce_effort(&self.selected_model, &self.selected_effort);
            }
        }
        self.selected_permission = keel_proto::PermissionMode::parse(&chat.permission);
    }

    fn current_harness_option(&self) -> Option<&HarnessOption> {
        self.harnesses.iter().find(|h| h.id == self.selected_harness)
    }

    // The answering teammate can use a different agent from the chat.
    // Shared turns prefix the adapter's question ID with the run ID.
    fn external_permission(id: &str) -> bool {
        id.starts_with("acp-permission:") || id.contains(":acp-permission:")
    }

    fn selected_harness_is_external(&self) -> bool {
        crate::composer::external_agent_setup(&self.selected_harness).is_some()
            || self.current_harness_option().is_some_and(|h| h.external)
    }

    fn selected_harness_missing(&self) -> bool {
        self.selected_harness_is_external()
            && !self.current_harness_option().is_some_and(|h| h.installed)
    }

    fn selected_harness_supports_plan(&self) -> bool {
        self.current_harness_option()
            .map_or_else(|| !self.selected_harness_is_external(), |h| h.supports_plan)
    }

    fn selected_harness_supports_models(&self) -> bool {
        self.current_harness_option()
            .map_or_else(|| !self.selected_harness_is_external(), |h| h.supports_model_selection)
    }

    /// Modes the selected harness honours (just Ask before the list loads).
    fn permission_modes(&self) -> &[keel_proto::PermissionMode] {
        self.harnesses
            .iter()
            .find(|h| h.id == self.selected_harness)
            .map(|h| h.permission_modes.as_slice())
            .filter(|modes| !modes.is_empty())
            .unwrap_or(&[keel_proto::PermissionMode::Ask])
    }

    fn effective_permission(&self) -> keel_proto::PermissionMode {
        Some(self.selected_permission)
            .filter(|m| self.permission_modes().contains(m))
            .unwrap_or_default()
    }

    /// A new chat starts from what was last picked for its harness. Models
    /// not loaded yet are checked when they arrive (`ensure_models`).
    fn apply_harness_prefs(&mut self) {
        if self.selected_harness_is_external() {
            self.selected_model.clear();
            self.selected_effort.clear();
            self.selected_permission = self.state.ui_settings.external_chat_permission();
            return;
        }
        let Some(prefs) = self
            .state
            .ui_settings
            .harness_prefs
            .get(&self.selected_harness)
            .cloned()
        else {
            return;
        };
        if !prefs.model.is_empty() {
            self.selected_model = prefs.model;
        }
        self.selected_effort = prefs.effort;
        if let Some(list) = self.models.get(&self.selected_harness) {
            if list.get(&self.selected_model).is_none() {
                self.selected_model = list.initial_model();
            }
            self.selected_effort = list.coerce_effort(&self.selected_model, &self.selected_effort);
        }
        self.selected_permission = keel_proto::PermissionMode::parse(&prefs.permission);
    }

    /// Saves the pickers as this harness's last choice.
    fn remember_harness_prefs(&mut self) {
        if self.active_bot().is_some() || self.selected_harness.is_empty() || self.selected_harness_is_external() {
            return;
        }
        let old = self
            .state
            .ui_settings
            .harness_prefs
            .get(&self.selected_harness);
        let model_name = match self
            .models
            .get(&self.selected_harness)
            .and_then(|l| l.get(&self.selected_model))
        {
            Some(m) => m.name.clone(),
            None => old
                .filter(|p| p.model == self.selected_model)
                .map(|p| p.model_name.clone())
                .unwrap_or_default(),
        };
        let prefs = keel_proto::HarnessPrefs {
            model: self.selected_model.clone(),
            model_name,
            effort: self.selected_effort.clone(),
            permission: self.selected_permission.as_str().to_string(),
        };
        let slot = self
            .state
            .ui_settings
            .harness_prefs
            .entry(self.selected_harness.clone())
            .or_default();
        if *slot != prefs {
            *slot = prefs;
            self.state.save_settings();
        }
    }

    fn select_permission(&mut self, mode: keel_proto::PermissionMode, cx: &mut Context<Self>) {
        let before = self.effective_permission();
        self.selected_permission = mode;
        if self.effective_permission() != before {
            self.permission_prev = before;
            self.permission_roll += 1;
        }
        if let Some(id) = self.current_chat.clone()
            && let Some(chat) = self.state.chats.get_mut(&id)
        {
            chat.plan_mode = false;
        } else {
            self.plan_mode_draft = false;
        }
        self.remember_harness_prefs();
        self.show_permission_menu = false;
        self.push_chat_options(cx);
        cx.notify();
    }

    /// Plan is a mode of the access control, as in Claude Code. It does not
    /// change the stored permission until the plan is approved.
    fn select_plan(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.current_chat.clone()
            && let Some(chat) = self.state.chats.get_mut(&id)
        {
            chat.plan_mode = true;
        } else {
            self.plan_mode_draft = true;
        }
        self.show_permission_menu = false;
        self.push_chat_options(cx);
        cx.notify();
    }

    fn subscribe_chat(&mut self, chat_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let generation = self.chat_gen;
        cx.spawn(async move |this, cx| {
            let res = client.subscribe_chat(&chat_id).await;
            let adopted = this.update(cx, |this, cx| {
                if this.chat_gen != generation {
                    return false;
                }
                match &res {
                    Ok(stream) => {
                        let buffered = this.pending_events.remove(stream).unwrap_or_default();
                        this.pending_events.clear();
                        this.chat_stream = Some(stream.clone());
                        for event in buffered {
                            this.apply_chat_event(event, cx);
                        }
                        this.load_plan_drafts_for_chat(&chat_id, cx);
                    }
                    Err(err) => this.report("subscribe_chat failed", err.clone()),
                }
                cx.notify();
                true
            });
            if !matches!(adopted, Ok(true))
                && let Ok(stream) = res
            {
                let _ = client.unsubscribe_chat(&stream).await;
            }
        })
        .detach();
    }

    /// What the active chat's harness allows for subagents. The engine
    /// answers for the harness it hosts; a chat on another device reports
    /// nothing (panel hidden).
    fn fetch_subagent_caps(&mut self, chat_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let generation = self.chat_gen;
        cx.spawn(async move |this, cx| {
            let caps = client.subagent_caps(&chat_id).await.ok();
            let _ = this.update(cx, |this, cx| {
                if this.chat_gen == generation
                    && let Some(caps) = caps
                {
                    this.subagent_caps = caps;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Match transcript order within each section, with live work first.
    pub(super) fn subagent_list(&self) -> Vec<&serde_json::Value> {
        let mut rows: Vec<_> = self.subagents.values().collect();
        rows.sort_by_key(|sub| {
            let live = crate::subagent_state::ChildState::parse(
                sub["status"].as_str().unwrap_or_default(),
            )
            .live();
            let start = sub["created_at"].as_i64().unwrap_or_default();
            (!live, start)
        });
        rows
    }

    fn active_subagent_count(&self) -> usize {
        self.subagents
            .values()
            .filter(|sub| {
                matches!(
                    sub.get("status").and_then(|v| v.as_str()),
                    Some("running" | "blocked" | "awaiting_input")
                )
            })
            .count()
    }

    /// Number of subagents currently in `"running"` state for the active chat.
    pub(super) fn running_subagent_count(&self) -> usize {
        self.subagents
            .values()
            .filter(|sub| sub.get("status").and_then(|v| v.as_str()) == Some("running"))
            .count()
    }

    pub(super) fn open_subagent_session(&mut self, subagent_id: &str, cx: &mut Context<Self>) {
        if self.subagent_open.is_none() && !self.reduced() {
            self.subagent_drill = Some((std::time::Instant::now(), false, subagent_id.to_string()));
        } else if self.subagent_open.as_deref() != Some(subagent_id) {
            self.subagent_drill = None;
        }
        self.subagent_open = Some(subagent_id.to_string());
        cx.notify();
    }

    pub(super) fn close_subagent_session(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.subagent_open.take() {
            self.subagent_drill =
                (!self.reduced()).then(|| (std::time::Instant::now(), true, prev));
        } else {
            self.subagent_drill = None;
        }
        cx.notify();
    }

    pub fn start_registry_subscription(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel::<RpcStreamItem>(1024);
        client.set_stream_sender(tx);
        cx.spawn(async move |this, cx| {
            if let Err(err) = client.subscribe_registry().await {
                tracing::warn!("subscribe_registry failed: {err}");
            }
            if let Err(err) = client.subscribe_browser().await {
                tracing::warn!("subscribe_browser failed: {err}");
            }
            while let Some(item) = rx.recv().await {
                if this
                    .update(cx, |this, cx| this.on_stream_item(item, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Route one stream item: registry paths update the sidebar; session
    /// events go to the transcript only when they belong to the active chat's
    /// stream (or are buffered while that stream id is still unknown).
    fn on_stream_item(&mut self, item: RpcStreamItem, cx: &mut Context<Self>) {
        if self.route_sidechat_stream(&item, cx) {
            return;
        }
        match &item.event {
            SubscribeEvent::MirrorDiff { path, view, .. } => {
                if path == "bots" {
                    self.bots.update_from_view(view);
                    // A rename or a new avatar repaints the bot-authored rows.
                    self.bot_messages_gen = self.bot_messages_gen.wrapping_add(1);
                    cx.notify();
                    return;
                }
                if let Some(id) = path.strip_prefix("spaces.") {
                    self.state.update_space_from_view(id, view);
                    cx.notify();
                    return;
                }
                if let Some(id) = path.strip_prefix("chats.") {
                    let before = self.state.chats.get(id).map(|chat| chat.status);
                    self.state.update_chat_from_view(id, view);
                    if let Some(runs) = view["active_teammates"].as_array() {
                        let mut active = Vec::new();
                        let mut pending = Vec::new();
                        for run in runs {
                            let Some(bot) = run["id"].as_str() else { continue };
                            active.push((bot.to_owned(), run["waiting"] == true));
                            if run["started"] != true {
                                pending.push(bot.to_owned());
                            }
                        }
                        if active.is_empty() {
                            self.bots.active.remove(id);
                        } else {
                            self.bots.active.insert(id.to_owned(), active);
                        }
                        if pending.is_empty() {
                            self.pending_target_bots.remove(id);
                        } else {
                            self.pending_target_bots.insert(id.to_owned(), pending);
                        }
                    }
                    self.sync_sidechat_status(id, cx);
                    let after = self
                        .state
                        .chats
                        .get(id)
                        .filter(|chat| !chat.tombstoned)
                        .map(|chat| chat.status);
                    if self.current_chat.as_deref() == Some(id)
                        && matches!(after, None | Some(ChatStatus::Idle | ChatStatus::Aborted))
                    {
                        self.clear_model_retries();
                    }
                    if before == Some(ChatStatus::AwaitingInput)
                        && after != Some(ChatStatus::AwaitingInput)
                    {
                        self.question_resolved.remove(id);
                    }
                    match (before, after) {
                        (Some(before), Some(after)) => {
                            if let Some(event) =
                                crate::notify::NotifyEvent::from_status_change(before, after)
                            {
                                self.on_chat_alert(id.to_string(), event, cx);
                            }
                            let left_running =
                                before == ChatStatus::Running && after != ChatStatus::Running;
                            let ended_while_waiting = before == ChatStatus::AwaitingInput
                                && matches!(after, ChatStatus::Idle | ChatStatus::Aborted);
                            if left_running || ended_while_waiting {
                                self.files_on_turn_end(id, cx);
                                self.invalidate_git_stats();
                                self.refresh_git_stats(cx);
                                // A held-back card can land on completion.
                                if self.current_chat.as_deref() == Some(id)
                                    && let Some(last) = self.msg_order.last().cloned()
                                {
                                    if after == ChatStatus::Aborted {
                                        self.freeze_regular_reply();
                                    }
                                    self.publish_rows(&last);
                                }
                            }
                        }
                        (_, None) => {
                            if self.unread.mark_read(id) {
                                self.refresh_dock_badge();
                            }
                        }
                        _ => {}
                    }
                    cx.notify();
                    return;
                }
                if let Some(id) = path.strip_prefix("diffs.") {
                    self.state.update_diff_from_view(id, view);
                    self.files_on_checkout_changed(id, cx);
                    cx.notify();
                    return;
                }
            }
            SubscribeEvent::StreamClosed { .. } => {
                if self.chat_stream.as_deref() == Some(item.stream.as_str()) {
                    self.clear_model_retries();
                    cx.notify();
                }
                return;
            }
            SubscribeEvent::TerminalOutput { .. } | SubscribeEvent::TerminalExit { .. } => {
                self.on_terminal_event(item, cx);
                return;
            }
            SubscribeEvent::DesignFrameRequest { .. } => {
                self.on_design_frame_request(item.event, cx);
                return;
            }
            SubscribeEvent::BrowserRequest { .. } => {
                self.on_browser_host_request(item.event, cx);
                return;
            }
            SubscribeEvent::BrowserCancel { request_id, chat } => {
                self.on_browser_cancel(request_id.clone(), chat.clone(), cx);
                return;
            }
            SubscribeEvent::Live { .. } | SubscribeEvent::ModelRetry { .. } => {}
        }
        if self.chat_stream.as_deref() == Some(item.stream.as_str()) {
            self.apply_chat_event(item.event, cx);
        } else if self.chat_stream.is_none() && self.current_chat.is_some() {
            self.pending_events
                .entry(item.stream)
                .or_default()
                .push(item.event);
        }
    }

    /// A chat finished, needs input, or failed: badge it, and bounce, banner,
    /// or chime per Settings → Notifications, unless you're looking at it.
    fn on_chat_alert(
        &mut self,
        chat_id: String,
        event: crate::notify::NotifyEvent,
        cx: &mut Context<Self>,
    ) {
        use crate::notify::{NotifyEvent, should_alert, should_play_sound};
        let settings = self.state.ui_settings.notifications.clone();
        let on_screen = !self.settings_surface.is_open()
            && (self.current_chat.as_deref() == Some(chat_id.as_str())
                || (self.right_panel_open()
                    && matches!(self.right_panel_active_kind(), Some(right_panel::RightTabKind::Sidechat(id)) if id == &chat_id)));
        if !should_alert(event, &settings, on_screen, self.window_active) {
            return;
        }
        self.unread.mark(&chat_id, event);
        self.refresh_dock_badge();
        if event == NotifyEvent::NeedsInput && settings.bounce {
            crate::platform_notify::bounce_dock();
        }
        if settings.banner {
            let chat = self.state.chats.get(&chat_id);
            let title = chat.map(|c| c.title.clone()).filter(|t| !t.is_empty());
            let is_auto = chat.is_some_and(|c| c.automation_source.is_some());
            let body = if is_auto {
                match event {
                    NotifyEvent::Finished => "Ready in Review Queue",
                    NotifyEvent::NeedsInput => "Automation needs your approval",
                    NotifyEvent::Error => "Automation stopped with an error",
                }
            } else {
                event.message()
            };
            crate::platform_notify::show_banner(
                title.as_deref().unwrap_or("Chat"),
                body,
                Some(&chat_id),
            );
        }
        if should_play_sound(&settings, crate::platform_notify::app_active())
            && self.sound_gate.allow(std::time::Instant::now())
            && let Some(sound) =
                crate::background::alert_sound(&self.state.data_dir, &settings.sound, event)
        {
            crate::platform_notify::play_sound(sound, settings.volume);
            self.sound_preview = None;
        }
        cx.notify();
    }

    /// A banner was clicked (or a `keel://` link opened): bring Keel to the
    /// front and open its chat, if that chat is still around.
    fn open_from_banner(&mut self, chat_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        cx.activate(true);
        window.activate_window();
        if let crate::notify::BannerAction::OpenChat(id) =
            crate::notify::banner_action(chat_id, |id| self.state.chats.contains_key(id))
        {
            self.close_pages();
            self.finish_settings_exit(cx);
            if let Some(parent) = self.sidechat_parent(&id).map(str::to_string) {
                self.state.open_or_focus_tab(&parent);
                self.sync_active_chat(window, cx);
                self.open_sidechat(id, window, cx);
            } else if self.state.chats.get(&id).is_some_and(|c| {
                c.status != ChatStatus::AwaitingInput
                    && c.automation_source.as_ref().is_some_and(|a| {
                        a.review_state != keel_proto::automations::AutomationReviewState::Promoted
                    })
            }) {
                self.open_automations_page(cx);
                self.automations.tab = automations::AutomationsTab::ReviewQueue;
                self.automations.selected_run_chat_id = Some(id);
            } else {
                self.state.open_or_focus_tab(&id);
            }
        }
        cx.notify();
    }

    /// The open chat is read (when the window is in front to show it).
    pub(super) fn mark_current_read(&mut self, cx: &mut Context<Self>) {
        if !self.window_active || self.settings_surface.is_open() {
            return;
        }
        if let Some(id) = self.current_chat.clone()
            && self.unread.mark_read(&id)
        {
            self.refresh_dock_badge();
            cx.notify();
        }
    }

    /// The Dock badge from the unread chats and the badge style.
    pub(super) fn refresh_dock_badge(&mut self) {
        let label = self
            .unread
            .dock_label(self.state.ui_settings.notifications.badge);
        if label != self.dock_label {
            crate::platform_notify::set_dock_badge(label.as_deref());
            self.dock_label = label;
        }
    }

    /// One message's doc view (rebuilt from push frames) onto its transcript entry.
    fn apply_message_view(&mut self, id: &str, view: &serde_json::Value, cx: &mut Context<Self>) {
        let role = view
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("assistant");
        // An approved plan starts the work without a user bubble.
        if role == "control" {
            if let Some(approval) = crate::plan::ApprovedPlan::from_control_view(view) {
                let row_id = approval.row_id.clone();
                let steps = &approval.steps;
                if !self.plan_cards.get(&row_id).is_some_and(|card| {
                    card.phase == crate::plan::Phase::Approved && &card.steps == steps
                }) {
                    self.plan_cards.insert(row_id, approval.card_state());
                    cx.notify();
                }
            }
            return;
        }
        let Some(text) = crate::turn::view_text(view) else {
            return;
        };
        let text = text.as_str();
        if role == "user"
            && let Some(chat) = self.current_chat.clone()
        {
            self.last_sent_prompt = Some((chat.clone(), text.to_string()));
            if let Some(target) = self.submitted_sends.remove(id) {
                self.start_prompt_loader(&chat, target, text);
            }
        }
        let images = ImageRef::parse_list(view);
        let bot_id = view
            .get("bot_id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        if bot_id.is_some()
            && self
                .messages
                .get(id)
                .is_none_or(|entry| entry.bot_id != bot_id)
        {
            self.bot_messages_gen += 1;
        }
        if let Some(bid) = bot_id.as_deref()
            && let Some(chat) = self.current_chat.as_ref()
            && let Some(list) = self.pending_target_bots.get_mut(chat)
        {
            list.retain(|pending| pending != bid);
        }
        let entry = self.message_entry(id, role);
        if bot_id.is_some() {
            entry.bot_id = bot_id;
        }
        entry.blocks.set_text(text);
        // The local echo already shows them; the doc confirms or fills in.
        if !images.is_empty() && entry.images != images {
            entry.images = images;
        }
        if entry.role == "assistant" {
            // Steps in stream order; live text ahead of the doc is kept.
            let old = std::mem::take(&mut entry.steps);
            entry.steps = crate::turn::merge_doc(id, old, crate::turn::doc_steps(view));
        } else if entry.role == "user" {
            let mut tags = Vec::new();
            for step in crate::turn::doc_steps(view) {
                if let crate::turn::DocStep::DesignFrame { tag, .. } = step {
                    tag.push_into(&mut tags);
                }
            }
            if !tags.is_empty() {
                entry.design_refs = tags;
            }
        }
        // Tools and thinking need no parse: show them now.
        self.publish_rows(id);
        self.mark_dirty(id.to_string(), cx);
        self.invalidate_suggestion();
        self.ensure_git_stats(cx);
    }

    fn apply_chat_event(&mut self, event: SubscribeEvent, cx: &mut Context<Self>) {
        match event {
            SubscribeEvent::MirrorDiff { path, view, .. } if path == "queued_sends" => {
                if let Ok(queue) = serde_json::from_value(view) {
                    self.queued_sends = queue;
                }
            }
            SubscribeEvent::MirrorDiff { path, view, .. } if path.starts_with("subagents.") => {
                if let Some(id) = path.strip_prefix("subagents.") {
                    if !crate::subagent_state::ChildState::parse(view["status"].as_str().unwrap_or_default()).live() {
                        self.subagent_stops.remove(id);
                    }
                    self.subagents.insert(id.to_string(), view);
                    self.subagents_gen = self.subagents_gen.wrapping_add(1);
                }
            }
            SubscribeEvent::MirrorDiff {
                path, view: frame, ..
            } if path.starts_with("messages.") => {
                let Some(id) = frame.get("id").and_then(|v| v.as_str()).map(str::to_string) else {
                    return;
                };
                let previous = self.doc_views.remove(&id);
                let first = previous.is_none();
                let Some(view) = crate::turn::apply_message_frame(previous, &frame) else {
                    tracing::warn!(message = %id, "message push frame out of step; waiting for a whole one");
                    return;
                };
                if first && view["role"] == "control" {
                    self.todo_state.turn_start = self.msg_order.len();
                }
                self.apply_message_view(&id, &view, cx);
                self.doc_views.insert(id, view);
                self.kick_motion(cx);
            }
            SubscribeEvent::ModelRetry { run_id, retry } => {
                let before = self.model_retries.label();
                self.model_retries.set(run_id, retry.is_some());
                if self.model_retries.label() != before {
                    self.refresh_retry_step(cx);
                }
            }
            SubscribeEvent::Live { agent_event } => match agent_event {
                // A subagent's words belong to its own transcript (the engine
                // pushes that record); here they would land in the parent's reply.
                AgentEvent::Text {
                    subagent: Some(_), ..
                } => {}
                AgentEvent::Text {
                    message_id, delta, ..
                } => {
                    self.invalidate_suggestion();
                    self.awaiting_first_output = false;
                    self.loader_verbs = main_pane::WRITING_VERBS;
                    let new_step = std::mem::take(&mut self.step_break);
                    let entry = self.message_entry(&message_id, "assistant");
                    entry.blocks.full_text.push_str(&delta);
                    crate::turn::push_text(&mut entry.steps, &message_id, &delta, new_step);
                    self.mark_dirty(message_id, cx);
                }
                // The engine pushes the message with its tool parts right after
                // each tool event; the group is drawn from that.
                AgentEvent::ToolStarted {
                    name,
                    kind,
                    subagent,
                    label,
                    ..
                } => {
                    self.step_break = true;
                    self.awaiting_first_output = false;
                    // A subagent's own tools leave the loader on "Waiting on a subagent".
                    if subagent.is_none() {
                        let cleaned = keel_proto::trim_progress_label(&label);
                        if !cleaned.is_empty() {
                            self.note_live_step(cleaned, std::time::Instant::now());
                            self.kick_motion(cx);
                        }
                        self.loader_verbs =
                            main_pane::tool_verbs(&name, kind.as_deref().unwrap_or_default());
                        cx.notify();
                    }
                }
                AgentEvent::ToolFinished { .. } => {}
                AgentEvent::ToolLabel {
                    tool_id,
                    label,
                    subagent,
                } => {
                    if subagent.is_none() {
                        let cleaned = keel_proto::trim_progress_label(&label);
                        if !cleaned.is_empty() {
                            self.note_live_step(cleaned, std::time::Instant::now());
                            let mut target_msg = None;
                            for (entry_id, entry) in self.messages.iter_mut() {
                                for step in &mut entry.steps {
                                    if let crate::turn::Step::Tools(tools) = step {
                                        for tool in tools {
                                            if tool.tool_id == tool_id {
                                                tool.label = cleaned.to_string();
                                                target_msg = Some(entry_id.clone());
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(msg_id) = target_msg {
                                self.publish_rows(&msg_id);
                            }
                            self.kick_motion(cx);
                            cx.notify();
                        }
                    }
                }
                // Progress and plans also arrive as the engine's message push.
                AgentEvent::ToolProgress { .. } | AgentEvent::Plan { .. } => {}
                // The engine also pushes the subagent's record (with its
                // transcript) right after each of these; the panel and the
                // indicator row are drawn from that.
                AgentEvent::SubagentStarted { .. } | AgentEvent::SubagentDone { .. } => {
                    let event_is_start = matches!(agent_event, AgentEvent::SubagentStarted { .. });
                    self.step_break = true;
                    self.awaiting_first_output = false;
                    self.loader_verbs = match event_is_start {
                        true => main_pane::tool_verbs("", "subagent"),
                        false => main_pane::WORKING_VERBS,
                    };
                }
                AgentEvent::SubagentRejected { .. } => {
                    self.step_break = true;
                    self.awaiting_first_output = false;
                    // A refusal is not a worker transition; leave any running sibling's
                    // activity alone. The engine pushes the terminal receipt separately.
                }
                AgentEvent::SubagentMeta { .. } => {}
                // The registry row carries the totals; its diff redraws the meter.
                AgentEvent::Usage { .. }
                | AgentEvent::ModelRetry { .. }
                | AgentEvent::ToolOutcomeSummary { .. } => {}
                AgentEvent::Question {
                    id,
                    questions,
                    subagent: None,
                } => {
                    self.awaiting_first_output = false;
                    if let Some(chat) = self.current_chat.clone() {
                        self.question_resolved.remove(&chat);
                        if self.question_exit.as_ref().is_some_and(|e| e.chat == chat) {
                            self.question_exit = None;
                        }
                        if !self
                            .question_panels
                            .get(&chat)
                            .is_some_and(|panel| panel.question_id == id)
                        {
                            self.set_picker(None, cx);
                            self.question_panels
                                .insert(chat, QuestionPanelState::new(id, questions));
                        }
                        self.focus_question = true;
                    }
                }
                // A subagent's own question is shown in the subagent panel.
                AgentEvent::Question { .. } => {}
                AgentEvent::Done { status } => {
                    if matches!(status, TurnStatus::Interrupted {} | TurnStatus::Aborted {}) {
                        self.freeze_regular_reply();
                    }
                    self.todo_state.turn_start = self.msg_order.len();
                    self.loader_verbs = &["Thinking"];
                    self.invalidate_suggestion();
                    self.awaiting_first_output = false;
                    // The turn is over: its file chips and MR links get a fresh look.
                    self.turn_gen += 1;
                    self.invalidate_git_stats();
                    self.refresh_git_stats(cx);
                    if let Some(chat) = self.current_chat.clone() {
                        self.pending_target_bots.remove(&chat);
                        if let Some(item) = self.state.chats.get_mut(&chat) {
                            item.status = match status {
                                TurnStatus::Completed {} | TurnStatus::Interrupted {} => {
                                    ChatStatus::Idle
                                }
                                TurnStatus::Aborted {} | TurnStatus::Errored { .. } => {
                                    ChatStatus::Aborted
                                }
                            };
                        }
                    }
                    let queued = std::mem::take(&mut self.publish_queue);
                    self.publish_task = None;
                    let last_assistant = self
                        .msg_order
                        .iter()
                        .rev()
                        .find(|m| self.messages.get(*m).is_some_and(|e| e.role == "assistant"))
                        .cloned();
                    for qid in queued {
                        if last_assistant.as_deref() != Some(qid.as_str()) {
                            self.publish_rows(&qid);
                        }
                    }
                    if let Some(last) = last_assistant {
                        self.row_motion_once = true;
                        self.publish_rows(&last);
                        self.row_motion_once = false;
                    }
                    if let Some(chat) = self.current_chat.clone() {
                        if let Some(panel) = self.question_panels.remove(&chat) {
                            self.begin_question_exit(chat, panel, None);
                        }
                    }
                    // A failed turn says why, inline, instead of just stopping.
                    let reason = match status {
                        TurnStatus::Errored { message } => Some(message),
                        TurnStatus::Aborted {} => Some("turn aborted".to_string()),
                        TurnStatus::Completed {} | TurnStatus::Interrupted {} => None,
                    };
                    if let Some(reason) = reason {
                        if reason.contains("Couldn't resume this session") {
                            if let Some((chat, text)) = self.last_sent_prompt.clone() {
                                self.state.set_draft(&chat, &text);
                                self.pending_composer_restore = Some((chat, text));
                            }
                        }
                        let id = format!("error-{}", uuid::Uuid::new_v4());
                        let entry = self.message_entry(&id, "error");
                        entry.blocks.set_text(&format!("⚠ {reason}"));
                        self.mark_dirty(id, cx);
                    }
                }
                AgentEvent::Reasoning {
                    subagent: Some(_), ..
                } => {}
                AgentEvent::Reasoning {
                    message_id, delta, ..
                } => {
                    let new_step = std::mem::take(&mut self.step_break);
                    crate::turn::push_reasoning(
                        &mut self.message_entry(&message_id, "assistant").steps,
                        &delta,
                        new_step,
                    );
                    // Batched: a delta per token would rebuild the turn's rows per token.
                    self.queue_publish(message_id, cx);
                }
            },
            _ => {}
        }
        cx.notify();
    }

    fn message_entry(&mut self, id: &str, role: &str) -> &mut MsgEntry {
        if !self.messages.contains_key(id) {
            self.msg_order.push(id.to_string());
        }
        self.messages
            .entry(id.to_string())
            .or_insert_with(|| MsgEntry {
                role: role.to_string(),
                bot_id: None,
                blocks: MessageBlockState::new(id.to_string()),
                steps: Vec::new(),
                images: Vec::new(),
                design_refs: Vec::new(),
            })
    }

    /// Publish the rows `id` belongs to. A user or error message is its own
    /// block. An assistant turn (consecutive assistant messages, which a
    /// driver may split around tool calls) is one block: its thinking, tool
    /// groups and text interleaved in stream order, then file/result chips.
    fn publish_rows(&mut self, id: &str) {
        self.publish_rows_with_transition(id, crate::transcript::RowTransition::Automatic);
    }

    fn publish_rows_with_transition(
        &mut self,
        id: &str,
        transition: crate::transcript::RowTransition,
    ) {
        if self.dev_plan_lock {
            return;
        }
        if self
            .messages
            .get(id)
            .is_some_and(|entry| entry.role == "control")
        {
            return;
        }
        let Some(entry) = self.messages.get(id) else {
            return;
        };
        // Rows that land while the open chat runs are live: they glide in,
        // and rows they replace fade out. Loading or idle, rows just appear.
        self.transcript.animate_new = self.active_status() == Some(ChatStatus::Running)
            || std::mem::take(&mut self.row_motion_once);
        if entry.role != "assistant" {
            let rows = entry.standalone_rows();
            let role = entry.role.clone();
            let later = self.later_messages(id);
            self.transcript
                .upsert_message_before(id, &role, rows, &later);
            self.settle_prior_streaming_turns(Some(id));
            return;
        }
        let Some(pos) = self.msg_order.iter().position(|m| m == id) else {
            return;
        };
        let entry_bot_id = entry.bot_id.clone();
        let layout = if self.active_bot().is_some() {
            TurnLayout::Direct
        } else if entry_bot_id.is_some() {
            TurnLayout::SharedBot
        } else {
            TurnLayout::Agent
        };
        let is_bot_turn = layout != TurnLayout::Agent;
        let assistant = |m: &String| {
            self.messages
                .get(m)
                .is_some_and(|e| e.role == "assistant" && e.bot_id == entry_bot_id)
        };
        let (start, end) = turn_span(&self.msg_order, pos, assistant);
        let turn = &self.msg_order[start..=end];
        // The turn's rows live under its first message's id.
        let head = turn[0].clone();
        let mut rows: Vec<TranscriptBlock> = Vec::new();
        let expanded = |row_id: &str| self.expanded_tools.contains(row_id);
        let mut finished = 0usize;
        // The live turn is still streaming.
        let last_turn = end + 1 == self.msg_order.len();
        let status = self.active_status();
        let streaming = last_turn && (status == Some(ChatStatus::Running) || self.dev_live);
        let stopped_reply = (!is_bot_turn && !self.stopped_replies.is_empty())
            .then(|| start.checked_sub(1).map(|i| self.msg_order[i].as_str()).unwrap_or(""))
            .and_then(|anchor| self.stopped_replies.get(anchor).cloned());
        let output_ready = stopped_reply.is_none() && file_changes_ready(last_turn, status, self.dev_live);
        let show_file_changes = !is_bot_turn && output_ready;
        let show_direct_documents = is_bot_turn && output_ready;
        let mut turn_runs: Vec<&(String, crate::runnable::Run)> = Vec::new();
        for m in turn {
            let Some(entry) = self.messages.get(m) else {
                continue;
            };
            turn_runs.extend(
                entry
                    .steps
                    .iter()
                    .filter_map(|step| match step {
                        crate::turn::Step::Commands(items) => Some(items.iter()),
                        _ => None,
                    })
                    .flatten(),
            );
            finished += entry
                .steps
                .iter()
                .filter_map(|step| match step {
                    crate::turn::Step::Tools(tools) => {
                        Some(tools.iter().filter(|t| t.state != "running").count())
                    }
                    _ => None,
                })
                .sum::<usize>();
            // Thinking, tools and text interleaved, in the order they streamed.
            crate::turn::push_rows(m, &entry.steps, &expanded, &mut rows);
        }
        if layout == TurnLayout::Direct && output_ready
            && let Some(todo) = composer_todo::extract_latest(turn, &self.messages)
            && !todo.all_done()
            && let Some(item) = todo.first_error().or_else(|| todo.active_item().map(|(_, item)| item))
                .or_else(|| todo.first_pending())
        {
            rows.push(TranscriptBlock::Paragraph {
                id: format!("{head}#unfinished"),
                content: format!("Still unchecked — {}", item.label),
                spans: Vec::new(),
            });
        }
        // Pair `show_commands` specs even when emitted in a different message of the same turn.
        crate::turn::attach_runs(&turn_runs, &mut rows);
        if !streaming {
            // A sibling can be running in another participant's turn. Likewise a
            // parent approval wait does not terminate its children.
            let no_live_owner = !matches!(status, Some(ChatStatus::Running | ChatStatus::AwaitingInput));
            settle_stale_live_rows(&mut rows, no_live_owner);
        }
        if last_turn
            && matches!(
                status,
                Some(ChatStatus::AwaitingInput | ChatStatus::Aborted)
            )
        {
            // This turn hasn't finished successfully; don't graft even an
            // older stored preview reference into an in-progress reply.
            rows.retain(|row| !matches!(row, TranscriptBlock::DesignFrames { .. }));
        }
        if is_bot_turn && last_turn
            && matches!(status, Some(ChatStatus::AwaitingInput | ChatStatus::Aborted))
        {
            rows.retain(|row| !teammate_media(row));
        }
        self.resolve_reply_images(turn, &mut rows, is_bot_turn);
        #[cfg(debug_assertions)]
        if self.dev_live && last_turn {
            if self.dev_step.as_deref() == Some("") {
                rows.clear();
            } else if let Some(label) = &self.dev_step {
                if let Some(tool) = rows.iter_mut().rev().find_map(|row| match row {
                    TranscriptBlock::ToolGroup { tools, .. } => tools.last_mut(),
                    _ => None,
                }) {
                    tool.label = label.clone();
                    tool.state = "running".into();
                    tool.ended_ms = None;
                }
            }
        }
        // Observe before folding, including while the trace is closed. A label
        // update must retain the title that was actually on screen.
        let now = std::time::Instant::now();
        for row in &rows {
            if let TranscriptBlock::ToolGroup { tools, .. } = row {
                for tool in tools.iter().filter(|tool| !tool.is_receipt()) {
                    let title = crate::trace::TraceStep::from(tool).title();
                    let previous = self.tool_lines.remove(&tool.tool_id);
                    self.tool_lines
                        .insert(tool.tool_id.clone(), next_step_line(previous, &title, now));
                }
            }
        }
        let mut file_changes =
            take_file_changes(&mut rows, show_file_changes || show_direct_documents);
        if show_file_changes && file_changes.is_empty() {
            let key = TurnChipKey {
                finished,
                turn_gen: self.turn_gen,
            };
            let mut chip = match self.turn_chips.get(&head) {
                Some((k, chip)) if *k == key => chip.clone(),
                _ => {
                    let chip = self.scan_turn_chips(turn.to_vec(), &head);
                    self.turn_chips.insert(head.clone(), (key, chip.clone()));
                    chip
                }
            };
            if let Some(TranscriptBlock::FileChanges { id, expanded, .. }) = &mut chip {
                *expanded = self.expanded_tools.contains(id.as_str());
            }
            file_changes.extend(chip);
        }
        // Steps fold into one line. While the turn runs that line names the
        // current step; afterwards it summarizes the calls.
        let summary_id = format!("{head}#worked");
        let open = !is_bot_turn
            && if self.expand_steps {
                !self.expanded_tools.contains(&format!("{summary_id}=0"))
            } else {
                self.expanded_tools.contains(&summary_id)
            };
        // Only the last turn owns the live line: republishing an older turn
        // (opening its steps) must not cut a swap in flight.
        let mut summary = (!is_bot_turn)
            .then(|| worked_summary(&rows, summary_id, open, streaming))
            .flatten();
        if let Some(TranscriptBlock::TurnSummary {
            live: true, label, ..
        }) = &mut summary
            && streaming
        {
            if let Some(step) = &self.dev_step {
                *label = step.clone();
            }
            if let Some(retry) = self.model_retries.label() {
                *label = retry.to_owned();
            }
            let cleaned = keel_proto::trim_progress_label(label).to_string();
            *label = cleaned.clone();
            self.note_live_step(&cleaned, std::time::Instant::now());
        } else if last_turn && !streaming {
            self.step_line = None;
        }
        if show_direct_documents {
            let cwd = self
                .current_chat
                .as_ref()
                .and_then(|id| self.state.chats.get(id))
                .map(|chat| chat.cwd.as_str());
            rows.extend(direct_document_rows(file_changes, cwd));
        } else {
            rows.extend(document_rows(file_changes));
        }
        let mut shown_components = HashSet::new();
        if !is_bot_turn
            && streaming
            && summary.as_ref().is_some_and(is_thinking_summary)
        {
            for item in self
                .transcript
                .items
                .iter()
                .rev()
                .take_while(|item| item.message_id == head)
            {
                if item.leaving.is_none() && is_component_row(&item.block) {
                    shown_components.insert(item.row_id().to_string());
                }
            }
        }
        rows = present_turn_rows_keeping(
            &head,
            rows,
            summary,
            layout,
            open,
            streaming,
            &shown_components,
        );
        if let Some(published) = stopped_reply {
            retain_published_reply(&mut rows, &published);
        }
        if open {
            group_trace_notes(&mut rows, &head, &self.expanded_tools);
        }
        let immediate_reply =
            !is_bot_turn && last_turn && (streaming || self.streaming_turns.contains(&head));
        if streaming {
            self.streaming_turns.insert(head.clone());
        } else {
            self.streaming_turns.remove(&head);
        }
        let later = self.later_messages(&head);
        self.transcript.publish_message(
            &head,
            "assistant",
            rows,
            &later,
            immediate_reply,
            transition,
        );
        self.settle_prior_streaming_turns(Some(&head));
    }

    /// Republish any older turn that was still marked streaming when a newer
    /// message/turn landed (e.g. during a main-agent -> `@Bot` handoff).
    fn settle_prior_streaming_turns(&mut self, current_head: Option<&str>) {
        let stale: Vec<String> = self
            .streaming_turns
            .iter()
            .filter(|t| current_head != Some(t.as_str()))
            .cloned()
            .collect();
        for t in stale {
            self.streaming_turns.remove(&t);
            let prev_motion = self.row_motion_once;
            self.row_motion_once = true;
            self.publish_rows(&t);
            self.row_motion_once = prev_motion;
        }
    }

    /// The messages after `id` in chat order.
    fn later_messages(&self, id: &str) -> Vec<String> {
        let pos = self
            .msg_order
            .iter()
            .position(|m| m == id)
            .map_or(self.msg_order.len(), |pos| pos + 1);
        self.msg_order[pos..].to_vec()
    }

    /// Trigger git stats refresh if not already cached for the workspace root.
    pub(super) fn ensure_git_stats(&mut self, cx: &mut Context<Self>) {
        if self
            .current_chat
            .as_ref()
            .and_then(|id| self.state.chats.get(id))
            .is_some_and(|c| self.state.is_scratch_chat(c))
        {
            return;
        }
        let Some(root) = self.mention_root().filter(|r| !r.is_empty()) else {
            return;
        };
        if GIT_DIFF_CACHE.lock().unwrap().contains_key(&root) {
            return;
        }
        self.refresh_git_stats(cx);
    }

    /// Invalidate cached git stats for the current chat's root so fresh stats are fetched.
    pub(super) fn invalidate_git_stats(&mut self) {
        if let Some(root) = self.mention_root() {
            GIT_DIFF_CACHE.lock().unwrap().remove(&root);
        }
    }

    /// Fetch git numstats and status asynchronously off the UI thread and update turn chips on completion.
    pub(super) fn refresh_git_stats(&mut self, cx: &mut Context<Self>) {
        if self
            .current_chat
            .as_ref()
            .and_then(|id| self.state.chats.get(id))
            .is_some_and(|c| self.state.is_scratch_chat(c))
        {
            return;
        }
        let Some(root) = self.mention_root().filter(|r| !r.is_empty()) else {
            return;
        };
        {
            let mut in_flight = GIT_DIFF_IN_FLIGHT.lock().unwrap();
            if !in_flight.insert(root.clone()) {
                return;
            }
        }
        let generation = self.chat_gen;
        cx.spawn(async move |this, cx| {
            let root_for_bg = root.clone();
            let stats = cx
                .background_spawn(async move { fetch_git_numstats(&root_for_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                GIT_DIFF_CACHE
                    .lock()
                    .unwrap()
                    .insert(root.clone(), Arc::new(stats));
                GIT_DIFF_IN_FLIGHT.lock().unwrap().remove(&root);
                if this.chat_gen != generation {
                    return;
                }
                this.turn_gen += 1;
                let mut turn_heads = Vec::new();
                let mut in_assistant_turn = false;
                for id in &this.msg_order {
                    if this.messages.get(id).is_some_and(|e| e.role == "assistant") {
                        if !in_assistant_turn {
                            in_assistant_turn = true;
                            if this
                                .turn_chips
                                .get(id)
                                .is_some_and(|(_, chips)| chips.is_some())
                            {
                                turn_heads.push(id.clone());
                            }
                        }
                    } else {
                        in_assistant_turn = false;
                    }
                }
                for head in turn_heads {
                    this.publish_rows(&head);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The turn's file chips, and its MR links offered (or tracked when one
    /// of its tools made one). Scans every message of the turn and stats the
    /// candidate files, so `publish_rows` caches the result per turn.
    fn scan_turn_chips(&mut self, turn: Vec<String>, head: &str) -> Option<TranscriptBlock> {
        let root = self.mention_root().unwrap_or_default();
        let roots = self.file_roots();
        let cached_stats = if !root.is_empty() {
            GIT_DIFF_CACHE.lock().unwrap().get(&root).cloned()
        } else {
            None
        };
        let entries: Vec<&MsgEntry> = turn.iter().filter_map(|m| self.messages.get(m)).collect();
        let is_git_repo = !root.is_empty() && std::path::Path::new(&root).join(".git").exists();
        let changes = collect_turn_file_changes(
            &entries,
            &root,
            &roots,
            is_git_repo,
            cached_stats.as_deref(),
        );
        if changes.is_empty() {
            return None;
        }

        let id = format!("{head}#files");
        let expanded = self.expanded_tools.contains(&id);
        Some(TranscriptBlock::FileChanges {
            id,
            card: crate::file_changes::FileChanges {
                root,
                files: changes,
                more: 0,
            },
            expanded,
        })
    }

    /// Publish `id`'s rows on the next batch (about two frames out), with
    /// whatever else queued meanwhile.
    fn queue_publish(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.publish_queue.contains(&id) {
            self.publish_queue.push(id);
        }
        if self.publish_task.is_some() {
            return;
        }
        self.publish_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PUBLISH_BATCH).await;
            let _ = this.update(cx, |this, cx| {
                this.publish_task = None;
                for id in std::mem::take(&mut this.publish_queue) {
                    this.publish_rows(&id);
                }
                this.kick_motion(cx);
                cx.notify();
            });
        }));
    }

    /// Where a relative path an agent mentions can live: the chat's folder
    /// and, for a worktree chat, `{data_dir}/worktrees/*/{chat_id}`.
    fn file_roots(&self) -> Vec<std::path::PathBuf> {
        let mut roots: Vec<std::path::PathBuf> =
            self.mention_root().into_iter().map(Into::into).collect();
        if let Some(chat) = &self.current_chat
            && let Ok(repos) = std::fs::read_dir(self.state.data_dir.join("worktrees"))
        {
            roots.extend(
                repos
                    .flatten()
                    .map(|r| r.path().join(chat))
                    .filter(|p| p.is_dir()),
            );
        }
        roots
    }

    /// Preview images and HTML in the right browser, falling back to the editor.
    pub(super) fn open_file_result(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::files::FileKind;
        if self.active_bot().is_some() {
            if self.teammate_artifact_owner().is_none() {
                self.report("Could not open artifact", "Open the teammate’s conversation first.");
                cx.notify();
                return;
            }
            self.open_teammate_file_result(path, window, cx);
            return;
        }
        let previewable = matches!(
            FileKind::of(&path),
            FileKind::Image | FileKind::Svg | FileKind::Html
        );
        if previewable && cfg!(target_os = "macos") && self.right_panel_allowed() {
            self.browser_preview(path, window, cx);
            return;
        }
        self.show_file(path.to_string_lossy().to_string(), window, cx);
    }

    /// Open a cited file in the right Files pane, jumping to `line` (1-based) when given.
    pub(super) fn open_file_at(
        &mut self,
        path: std::path::PathBuf,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if line.is_none() || self.active_bot().is_some() {
            self.open_file_result(path, window, cx);
            return;
        }
        self.show_file_at(path.to_string_lossy().to_string(), line, window, cx);
    }

    /// Open or close a folded row (`{message_id}#tools` / `#reasoning`).
    pub(super) fn toggle_row(&mut self, row_id: &str, cx: &mut Context<Self>) {
        self.toggle_row_with_motion(row_id, true, cx);
    }

    fn toggle_row_with_motion(&mut self, row_id: &str, animate: bool, cx: &mut Context<Self>) {
        let explicit = row_id
            .rsplit_once('=')
            .filter(|(_, state)| matches!(*state, "0" | "1"))
            .map(|(line, _)| line);
        let group_id = explicit.and_then(|line| line.split_once('~').map(|(group, _)| group));
        let trace_ix = self.transcript.items.iter().position(|item| {
            use crate::markdown::TranscriptBlock;
            item.leaving.is_none()
                && ((group_id.is_some_and(|group| item.row_id() == group)
                    && matches!(&item.block, TranscriptBlock::ToolGroup { tools, .. } if tools.iter().any(|tool| !tool.is_receipt())))
                    || (explicit == Some(item.row_id())
                        && matches!(item.block, TranscriptBlock::SubagentGroup { .. }))
                    || (explicit.is_none() && item.row_id() == row_id
                        && matches!(item.block, TranscriptBlock::TurnSummary { .. } | TranscriptBlock::TraceNotes { .. } | TranscriptBlock::Reasoning { .. })))
        });
        let anchor = trace_ix.and_then(|_| self.transcript.hold_inline_disclosure());
        // A trace line sends the state the user chose: `{line}=1` or `=0`.
        let base = match row_id.rsplit_once('=') {
            _ if self.expand_steps && row_id.ends_with("#worked") => {
                let closed = format!("{row_id}=0");
                if !self.expanded_tools.remove(&closed) {
                    self.expanded_tools.insert(closed);
                }
                row_id
            }
            Some((base, "0" | "1")) => {
                self.expanded_tools.remove(&format!("{base}=0"));
                self.expanded_tools.remove(&format!("{base}=1"));
                self.expanded_tools.insert(row_id.to_string());
                base
            }
            _ => {
                if !self.expanded_tools.remove(row_id) {
                    self.expanded_tools.insert(row_id.to_string());
                }
                row_id
            }
        };
        self.open_lines_cache = None;
        self.fold_gen += 1;
        self.fold_toggles
            .retain(|_, stamp| stamp.at.elapsed() < Duration::from_secs(1));
        let opening = if explicit.is_some() {
            row_id.ends_with("=1")
        } else if self.expand_steps && base.ends_with("#worked") {
            !self.expanded_tools.contains(&format!("{base}=0"))
        } else {
            self.expanded_tools.contains(base)
        };
        let stamp = (animate && !self.reduced()).then(|| {
            crate::trace_view::ToggleStamp::new(
                self.fold_gen,
                std::time::Instant::now(),
                opening,
                self.fold_toggles.get(base),
            )
        });
        if let Some(stamp) = stamp {
            self.fold_toggles.insert(base.to_string(), stamp);
        } else {
            self.fold_toggles.remove(base);
        }
        // Line ids are `{message}#{n}~{tool}`: the message is before the row's `#`.
        let row = base.split_once('~').map_or(base, |(row, _)| row);
        if let Some((message_id, _)) = row.rsplit_once('#') {
            let message_id = message_id.to_string();
            // A single reversible clock drives all rows inside a disclosure.
            use crate::transcript::RowTransition;
            let agent_fold = trace_ix.is_some_and(|ix| {
                matches!(self.transcript.items[ix].block, TranscriptBlock::SubagentGroup { .. })
            });
            let transition = if agent_fold || row.ends_with("#worked") || row.ends_with("#trace-notes") {
                stamp.map_or(RowTransition::Instant, RowTransition::Disclosure)
            } else {
                RowTransition::Automatic
            };
            self.publish_rows_with_transition(&message_id, transition);
        }
        // Nested script rows live inside a virtual ToolGroup. Their change
        // may not appear in the top-level override vector and must still be
        // measured, using the same anchored viewport as the main fold.
        if let Some(group) = group_id
            && let Some(ix) = self.transcript.items.iter().position(|item| item.row_id() == group)
        {
            self.transcript.list_state.remeasure_items(ix..ix + 1);
        }
        if let Some(anchor) = anchor {
            self.transcript.restore_inline_disclosure(anchor);
        }
        self.kick_motion(cx);
        cx.notify();
    }

    /// Trace lines the user opened or closed, by line id.
    pub(super) fn open_lines(&self) -> HashMap<String, bool> {
        self.expanded_tools
            .iter()
            .filter_map(|id| match id.rsplit_once('=')? {
                (base, "1") => Some((base.to_string(), true)),
                (base, "0") => Some((base.to_string(), false)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn open_lines_rc(&mut self) -> std::rc::Rc<HashMap<String, bool>> {
        if let Some(cached) = &self.open_lines_cache {
            return cached.clone();
        }
        let rc = std::rc::Rc::new(self.open_lines());
        self.open_lines_cache = Some(rc.clone());
        rc
    }

    /// ⌘⌥E: show or hide the steps of every turn.
    pub(super) fn toggle_expand_steps(&mut self, cx: &mut Context<Self>) {
        self.expand_steps = !self.expand_steps;
        self.expanded_tools.retain(|id| !id.ends_with("#worked=0"));
        self.open_lines_cache = None;
        self.fold_toggles.retain(|id, _| !id.ends_with("#worked"));
        let heads: Vec<String> = self.msg_order.clone();
        for id in heads {
            if self
                .messages
                .get(&id)
                .is_some_and(|e| e.role == "assistant")
            {
                self.publish_rows_with_transition(&id, crate::transcript::RowTransition::Instant);
            }
        }
        self.kick_motion(cx);
        cx.notify();
    }

    /// Repaint while trace motion is live: 60fps while a fold glides, 30fps
    /// while only shimmers run, nothing when idle or the app is in the
    /// background. One task; it ends itself when nothing moves.
    pub(super) fn kick_motion(&mut self, cx: &mut Context<Self>) {
        if self.motion_ticker.is_some() {
            return;
        }
        self.motion_ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(frame) = this.update(cx, |this, cx| {
                    let external_fold_host = this.right_panel_open() || this.lightbox.is_some();
                    let folding = external_fold_host
                        && !this.reduced()
                        && this
                            .fold_toggles
                            .values()
                            .any(|stamp| stamp.at.elapsed() < Duration::from_millis(360));
                    let running = !this.reduced()
                        && (this.running_subagent_count() > 0
                            || (this.transcript.row_motion.traces_active(
                                &this.transcript.items,
                                crate::trace_view::now_ms(),
                            ) && this.transcript.row_motion.visible(
                                &this.transcript.list_state,
                                &this.transcript.items,
                                crate::trace_view::now_ms(),
                            )));
                    // The model picker's skeleton, and its crossfade into rows.
                    let picker = this.model_picker_is_open()
                        && (this.demo_model_loader
                            || this.models_loading.contains(&this.selected_harness)
                            || this
                                .models_ready_at
                                .get(&this.selected_harness)
                                .is_some_and(|at| {
                                    at.elapsed() < Duration::from_millis(MODEL_FADE_MS + 40)
                                }));
                    let chrome_animating = folding
                        || (!this.reduced() && picker)
                        || (!this.reduced() && this.model_menu_animating())
                        || this
                            .todo_state
                            .animating(std::time::Instant::now(), this.reduced());
                    let reap_pending = this.transcript.has_motion();
                    if !chrome_animating && !running && !reap_pending {
                        this.motion_ticker = None;
                        return None;
                    }
                    if cx.active_window().is_some() {
                        cx.notify();
                    }
                    Some(if chrome_animating {
                        16
                    } else if running {
                        33
                    } else {
                        220
                    })
                }) else {
                    return;
                };
                let Some(ms) = frame else { return };
                cx.background_executor()
                    .timer(Duration::from_millis(ms))
                    .await;
            }
        }));
    }

    /// Copy a code block; its button shows a check for a moment.
    pub(super) fn copy_code(&mut self, row_id: String, content: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(content));
        self.mark_copied(row_id, cx);
    }

    /// A diagram as a PNG. Drawing and encoding take ~1s for a big chart, so
    /// they run in the background; "Copied" shows when it is on the clipboard.
    pub(super) fn copy_image(
        &mut self,
        row_id: String,
        source: String,
        tokens: Tokens,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = crate::mermaid::png_job(&source, &tokens) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(png) = cx.background_spawn(async move { job() }).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, png);
                cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image));
                this.mark_copied(row_id, cx);
            });
        })
        .detach();
    }

    /// A generative UI chart as a 2x PNG with card background and padding.
    pub(super) fn copy_chart_image(
        &mut self,
        row_id: String,
        chart: crate::chart::Chart,
        tokens: Tokens,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = chart.png_job(&tokens) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(png) = cx.background_spawn(async move { job() }).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, png);
                cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image));
                this.mark_copied(row_id, cx);
            });
        })
        .detach();
    }

    /// Copies a local image file (PNG/JPEG/WebP/GIF) to the clipboard as PNG.
    pub(super) fn copy_local_image_file(
        &mut self,
        row_id: String,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let png = cx
                .background_spawn(async move {
                    let bytes = std::fs::read(&path).ok()?;
                    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                        return Some(bytes);
                    }
                    if matches!(
                        crate::files::FileKind::of(&path),
                        crate::files::FileKind::Svg
                    ) {
                        return crate::thumbs::rasterize_svg_png(&bytes, 1600, 1200);
                    }
                    let img = image::load_from_memory(&bytes).ok()?;
                    let mut out = Vec::new();
                    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                        .ok()?;
                    Some(out)
                })
                .await;
            let Some(png) = png else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, png);
                cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image));
                this.mark_copied(row_id, cx);
            });
        })
        .detach();
    }

    fn mark_copied(&mut self, row_id: String, cx: &mut Context<Self>) {
        self.copied = Some((row_id, std::time::Instant::now()));
        cx.spawn(async move |this, cx| {
            // A code block's "Copied" tip holds without frames; wake it for its exit.
            let hold = Duration::from_millis(crate::code_block::COPIED_HOLD_MS as u64);
            cx.background_executor().timer(hold).await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(1500) - hold)
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .copied
                    .as_ref()
                    .is_some_and(|(_, at)| at.elapsed() >= Duration::from_millis(1400))
                {
                    this.copied = None;
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ── Markdown parsing: background, coalesced ─────────────────────────

    fn mark_dirty(&mut self, message_id: String, cx: &mut Context<Self>) {
        self.dirty.insert(message_id);
        self.kick_parse(cx);
    }

    /// At most one parse job in flight. Deltas that arrive meanwhile only
    /// append text and mark the message dirty; the next job picks them up.
    fn kick_parse(&mut self, cx: &mut Context<Self>) {
        if self.parse_in_flight || self.dirty.is_empty() {
            return;
        }
        // One job per text: a user/error message's whole text (`None`), or
        // each text step of an assistant message (`Some(ordinal)`).
        let mut jobs: Vec<(String, Option<usize>, MessageBlockState)> = Vec::new();
        for id in std::mem::take(&mut self.dirty) {
            let Some(entry) = self.messages.get(&id) else {
                continue;
            };
            if entry.role == "assistant" {
                let texts = entry.steps.iter().filter_map(|s| match s {
                    crate::turn::Step::Text(state) => Some(state),
                    _ => None,
                });
                // Only texts with new text since their last parse (in practice
                // the open, streaming one): sealed steps are not cloned again.
                jobs.extend(
                    texts
                        .enumerate()
                        .filter(|(_, state)| state.needs_parse())
                        .map(|(ix, state)| (id.clone(), Some(ix), state.clone())),
                );
            } else {
                jobs.push((id, None, entry.blocks.clone()));
            }
        }
        if jobs.is_empty() {
            return;
        }
        self.parse_in_flight = true;
        let generation = self.chat_gen;
        cx.spawn(async move |this, cx| {
            let parsed = cx
                .background_spawn(async move {
                    jobs.into_iter()
                        .map(|(id, ix, mut s)| {
                            s.reparse_tail();
                            (id, ix, s)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.parse_in_flight = false;
                if this.chat_gen == generation {
                    let mut touched: Vec<String> = Vec::new();
                    for (id, ix, parsed) in parsed {
                        if this.apply_parsed(&id, ix, parsed) && !touched.contains(&id) {
                            touched.push(id);
                        }
                    }
                    for id in touched {
                        this.publish_rows(&id);
                    }
                }
                this.kick_parse(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Store a finished parse. False when the text it parsed was replaced
    /// meanwhile (that text is already dirty again).
    fn apply_parsed(
        &mut self,
        id: &str,
        ordinal: Option<usize>,
        mut parsed: MessageBlockState,
    ) -> bool {
        let Some(entry) = self.messages.get_mut(id) else {
            return false;
        };
        let target = match ordinal {
            None => Some(&mut entry.blocks),
            Some(ix) => entry
                .steps
                .iter_mut()
                .filter_map(|s| match s {
                    crate::turn::Step::Text(state) => Some(state),
                    _ => None,
                })
                .nth(ix),
        };
        let Some(target) = target else {
            return false;
        };
        if target.message_id != parsed.message_id
            || !target.full_text.starts_with(parsed.full_text.as_str())
        {
            return false;
        }
        if target.full_text.len() > parsed.full_text.len() {
            // More text arrived while parsing: keep the progress, parse again.
            parsed.full_text = target.full_text.clone();
            self.dirty.insert(id.to_string());
        }
        *target = parsed;
        true
    }

    // ── Composer ────────────────────────────────────────────────────────

    fn on_composer_changed(&mut self, cx: &mut Context<Self>) {
        let prev_mention = self.mention.clone();
        self.update_mention(cx);
        let text = self.composer.read(cx).value().to_string();
        let now_empty = text.is_empty();
        let now_blank = text.trim().is_empty();
        let ui_changed = self.mention != prev_mention
            || now_empty != self.composer_was_empty
            || now_blank != self.composer_was_blank;
        self.composer_was_empty = now_empty;
        self.composer_was_blank = now_blank;
        if let Some(chat) = self.current_chat.clone() {
            self.draft_save = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let _ = this.update(cx, |this, _| this.state.set_draft(&chat, &text));
            }));
        }
        if ui_changed {
            cx.notify();
        }
    }

    /// Open, update or close the `@` menu from the text before the caret.
    /// Disabled in Bot DMs (no `/` skill calls or `@` file referencing).
    fn update_mention(&mut self, cx: &mut Context<Self>) {
        if self.active_bot().is_some() {
            self.mention = None;
            return;
        }
        let (text, cursor) = {
            let input = self.composer.read(cx);
            (input.value().to_string(), input.cursor())
        };
        let (at, query, slash) = if let Some((at, query)) =
            crate::mention::slash_query(&text, cursor)
        {
            (at, query, true)
        } else if let Some((at, query)) = self.regular_at_query(&text, cursor).or_else(|| {
            let board = self.active_design_mention_board()?;
            let owner = self.current_chat.as_deref()?;
            let input = self.composer.read(cx);
            if !input.selected_range().is_empty() {
                return None;
            }
            let (at, query) = frame_mentions::query(
                &text,
                cursor,
                input.tokens().iter().map(|span| span.range()),
            )?;
            let selected = board.read(cx).selected_composer_nodes(owner);
            let selected_ids: Vec<u64> = selected.iter().map(|n| n.target_node_id()).collect();
            (!frame_mentions::rank_nodes(board.read(cx).composer_nodes(owner), &selected_ids, query).is_empty())
                .then_some((at, query))
        }) {
            (at, query, false)
        } else {
            self.mention = None;
            return;
        };
        // The `@` of a bot or frame pill should not reopen the picker.
        if mention_inline::inside_token(
            self.composer
                .read(cx)
                .tokens()
                .iter()
                .map(|span| span.range()),
            at,
        ) {
            self.mention = None;
            return;
        }
        let query = query.to_string();
        let active = match &self.mention {
            Some(m) if m.at == at && m.query == query && m.slash == slash => m.active,
            _ => 0,
        };
        let opening = !self.mention.as_ref().is_some_and(|m| m.slash);
        self.mention = Some(Mention {
            at,
            query,
            active,
            slash,
        });
        if slash {
            // Fresh each time the menu opens (a skill added since shows up);
            // the last list stays up meanwhile.
            self.ensure_commands(opening, cx);
            // Mid-sentence a `/word` is often just text: the menu only comes up
            // when something matches, so it never sits empty or eats Enter.
            let loaded = self.commands.contains_key(&self.commands_key());
            if at > 0 && loaded && self.mention_matches(cx).is_empty() {
                self.mention = None;
            }
        } else {
            self.ensure_at_candidates(cx);
        }
    }

    fn regular_at_query<'a>(&self, text: &'a str, cursor: usize) -> Option<(usize, &'a str)> {
        let names: Vec<_> = self
            .bots
            .store
            .bots
            .iter()
            .filter(|bot| !bot.builtin)
            .map(|bot| bot.name.as_str())
            .collect();
        crate::mention::bot_mention_query(text, cursor, &names)
            .or_else(|| crate::mention::mention_query(text, cursor))
    }

    fn active_design_mention_board(&self) -> Option<Entity<crate::design_frames::DesignEditor>> {
        if self.active_bot().is_some() {
            return None;
        }
        self.existing_design_editor(self.current_chat.as_deref()?)
    }

    pub(super) fn push_design_refs(
        &mut self,
        nodes: Vec<keel_proto::design_frames::FrameRef>,
        focus_composer: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.current_chat.as_deref() else {
            return;
        };
        let mut changed = false;
        for node in nodes {
            if !node.valid() || !node.belongs_to_chat(owner) {
                continue;
            }
            let item = MentionItem::Frame(node);
            let key = item.key();
            if self.refs_leaving.remove(&key).is_some() {
                changed = true;
            } else if !self.pending_refs.iter().any(|existing| existing.key() == key) {
                self.pending_refs.push(item);
                changed = true;
            }
        }
        if focus_composer {
            self.composer.update(cx, |input, _| {
                // Focus happens on next render pass if no window ref is here;
                // callers with Window focus immediately.
                let _ = input;
            });
            self.focus_composer_pending = true;
        }
        if changed || focus_composer {
            cx.notify();
        }
    }

    fn ensure_at_candidates(&mut self, cx: &mut Context<Self>) {
        if self.active_bot().is_some() {
            return;
        }
        let root = self.mention_root();
        if let Some(dirs) = self
            .projects
            .mention_dirs(self.current_chat.as_deref(), root.as_deref())
        {
            for dir in dirs {
                self.ensure_folder_paths(dir, cx);
            }
        } else if let Some(root) = root {
            self.ensure_folder_paths(root, cx);
        }
    }

    /// The folder `@` paths are relative to: the open chat's working folder, or
    /// the real folder the next chat will run in.
    pub(super) fn mention_root(&self) -> Option<String> {
        match self
            .current_chat
            .as_ref()
            .and_then(|id| self.state.chats.get(id))
        {
            Some(chat) => {
                if !chat.cwd.is_empty() {
                    Some(chat.cwd.clone())
                } else if self.state.is_scratch_chat(chat) {
                    None
                } else {
                    self.state
                        .spaces
                        .get(&chat.space_id)
                        .map(|s| s.path.clone())
                }
            }
            None => self
                .state
                .target_space_for_new_session()
                .filter(|s| !self.state.is_scratch_space(s))
                .map(|s| s.path),
        }
    }

    /// The harness a `/` command goes to: the open chat's, else the one the
    /// next chat will use.
    pub(super) fn slash_harness(&self) -> String {
        self.current_chat
            .as_ref()
            .and_then(|id| self.state.chats.get(id))
            .map(|c| c.harness.clone())
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| self.selected_harness.clone())
    }

    /// Cache key for the `/` menu's list: harness and folder.
    pub(super) fn commands_key(&self) -> String {
        format!(
            "{}\0{}",
            self.slash_harness(),
            self.mention_root().unwrap_or_default()
        )
    }

    fn ensure_commands(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let key = self.commands_key();
        if (self.commands.contains_key(&key) && !refresh)
            || !self.commands_loading.insert(key.clone())
        {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let params =
            serde_json::json!({ "harness": self.slash_harness(), "cwd": self.mention_root() });
        cx.spawn(async move |this, cx| {
            let res = client.call("list_commands", params).await;
            let _ = this.update(cx, |this, cx| {
                this.commands_loading.remove(&key);
                let list = res
                    .map(|v| {
                        v["commands"]
                            .as_array()
                            .map(|r| r.iter().map(SlashCommand::parse).collect())
                            .unwrap_or_default()
                    })
                    .unwrap_or_else(|err| {
                        this.report("list_commands failed", err);
                        Vec::new()
                    });
                this.commands.insert(key, list);
                // Re-judge the open `/` against the list that just landed (a
                // mid-sentence one with no match closes).
                if this.mention.as_ref().is_some_and(|m| m.slash) {
                    this.update_mention(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_folder_paths(&mut self, root: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.folder_paths.contains_key(&root) || !self.folder_paths_loading.insert(root.clone())
        {
            return;
        }
        cx.spawn(async move |this, cx| {
            let paths = client.list_paths(&root).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.folder_paths_loading.remove(&root);
                this.folder_paths.insert(root, paths);
                cx.notify();
            });
        })
        .detach();
    }

    /// The `@` menu's rows right now.
    fn mention_matches(&self, cx: &gpui::App) -> Vec<MentionItem> {
        self.mention
            .as_ref()
            .map(|m| self.mention_matches_for(m, cx))
            .unwrap_or_default()
    }

    /// Up/down in the open `@` menu. False when it is closed.
    pub(super) fn mention_step(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let count = self.mention_matches(cx).len();
        let Some(m) = self.mention.as_mut() else {
            return false;
        };
        if count == 0 && !m.slash {
            return false;
        }
        if count > 0 {
            m.active = if down {
                (m.active + 1) % count
            } else {
                (m.active + count - 1) % count
            };
        }
        cx.notify();
        true
    }

    /// Take `item` from the `@` / `/` menu: what was typed is cleared and the
    /// item becomes a card in the input's row. With `drill` (Tab) a folder
    /// instead fills in its path and keeps the menu open, to go deeper.
    fn accept_mention(
        &mut self,
        item: Option<MentionItem>,
        drill: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(m) = self.mention.as_ref() else {
            return false;
        };
        let Some(item) =
            item.or_else(|| self.mention_matches_for(m, cx).into_iter().nth(m.active))
        else {
            if m.slash {
                self.mention = None;
                return true;
            }
            // A hidden @ picker must not consume Enter or Tab.
            return false;
        };
        let m = self.mention.take().expect("mention checked above");
        let text = if let Some(path) = item.drill_text(drill) {
            path
        } else if drill
            && let MentionItem::Frame(ref frame) = item
            && self
                .active_design_mention_board()
                .is_some_and(|board| {
                    board
                        .read(cx)
                        .composer_node_has_children(frame.target_node_id())
                })
        {
            format!("@{}/", frame.name)
        } else {
            match item {
                // One command per message, first among the cards: it leads the
                // message on send, where the CLI expands it.
                MentionItem::Command(command) => {
                    self.pending_refs
                        .retain(|r| !matches!(r, MentionItem::Command(_)));
                    self.refs_leaving.remove(&command.insert);
                    self.pending_refs.insert(0, MentionItem::Command(command));
                    String::new()
                }
                // A created bot goes into the text at the caret, as an inline pill
                // that is the `@Name` mention itself. Where it was picked is where
                // it is sent and shown; several can be picked, and routing reads
                // them from the text like a typed `@Name`.
                MentionItem::Bot(bot) => {
                    self.insert_bot_mention(m.at, &bot, window, cx);
                    self.update_mention(cx);
                    cx.notify();
                    return true;
                }
                MentionItem::Frame(frame) => {
                    self.accept_frame_mention(&m, &frame, window, cx);
                    self.update_mention(cx);
                    cx.notify();
                    return true;
                }
                item => {
                    // Picking one that is folding away brings it back instead.
                    if self.refs_leaving.remove(&item.key()).is_none()
                        && !self.pending_refs.contains(&item)
                    {
                        self.pending_refs.push(item);
                    }
                    String::new()
                }
            }
        };
        self.composer.update(cx, |input, cx| {
            let end = input.cursor();
            replace_mention_query(input, m.at..end, text, window, cx);
        });
        self.update_mention(cx);
        cx.notify();
        true
    }

    fn accept_frame_mention(
        &mut self,
        mention: &Mention,
        picked: &keel_proto::design_frames::FrameRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self
            .current_chat
            .clone()
            .filter(|owner| picked.belongs_to_chat(owner))
        else {
            return;
        };
        let Some(board) = self.active_design_mention_board() else {
            return;
        };
        let Some(live) = board
            .read(cx)
            .composer_node(&owner, picked.target_node_id())
        else {
            return;
        };
        self.composer.update(cx, |input, cx| {
            let cursor = input.cursor();
            let value = input.value();
            let Some((at, query)) = frame_mentions::query(
                value.as_str(),
                cursor,
                input.tokens().iter().map(|span| span.range()),
            ) else {
                return;
            };
            if !mention.slash && at == mention.at && query == mention.query {
                frame_mentions::insert(input, at..cursor, &owner, &live, window, cx);
            }
        });
        self.set_design_hover_highlight(None, cx);
    }

    /// Picked references that aren't folding away: what a send includes.
    fn live_refs(&self) -> impl Iterator<Item = &MentionItem> {
        self.pending_refs
            .iter()
            .filter(|r| !self.refs_leaving.contains_key(&r.key()))
    }

    /// A card's ×: it folds away in place, then leaves the list.
    fn remove_ref(&mut self, item: MentionItem, cx: &mut Context<Self>) {
        self.refs_gen += 1;
        let (n, key) = (self.refs_gen, item.key());
        self.refs_leaving.insert(key.clone(), n);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::SLOW + Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.refs_leaving.get(&key) == Some(&n) {
                    this.refs_leaving.remove(&key);
                    this.pending_refs.retain(|r| r.key() != key);
                    this.chip_widths.borrow_mut().remove(&key);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The picked repo's matching issues (none without a repo), then files.
    fn mention_matches_for(&self, m: &Mention, cx: &gpui::App) -> Vec<MentionItem> {
        if m.slash {
            let commands = self
                .commands
                .get(&self.commands_key())
                .map(Vec::as_slice)
                .unwrap_or_default();
            let keys: Vec<(&str, &str)> = commands
                .iter()
                .map(|c| (c.name.as_str(), c.description.as_str()))
                .collect();
            let query = m.query.strip_prefix("skill:").unwrap_or(&m.query);
            return crate::mention::rank_commands(&keys, query, MENTION_COMMAND_ROWS)
                .into_iter()
                .map(|ix| MentionItem::Command(commands[ix].clone()))
                .collect();
        }
        self.regular_at_matches_with_frames(&m.query, cx)
    }

    fn regular_at_matches_with_frames(&self, query: &str, cx: &gpui::App) -> Vec<MentionItem> {
        let mut frame_items = Vec::new();
        if self.active_bot().is_none()
            && let Some(owner) = self.current_chat.as_deref()
            && let Some(editor) = self.active_design_mention_board()
        {
            let board = editor.read(cx);
            let selected = board.selected_composer_nodes(owner);
            let selected_ids: Vec<u64> = selected.iter().map(|n| n.target_node_id()).collect();
            frame_items.extend(
                frame_mentions::rank_nodes(board.composer_nodes(owner), &selected_ids, query)
                    .into_iter()
                    .map(MentionItem::Frame),
            );
        }
        let mut items = self.regular_at_matches(query);
        if self.design_frames_panel_visible() {
            // Keep Design board items right at the top when actively designing.
            let insert_at = items
                .iter()
                .position(|item| !matches!(item, MentionItem::Bot(_)))
                .unwrap_or(items.len());
            items.splice(insert_at..insert_at, frame_items);
        } else {
            items.extend(frame_items);
        }
        items
    }

    /// The regular composer’s created bots, repo issues, and scoped files.
    fn regular_at_matches(&self, query: &str) -> Vec<MentionItem> {
        if self.active_bot().is_some() {
            return Vec::new();
        }
        // Created bots first: `@` in a regular chat is how you hand the turn
        // to one. Dr. Keelee and other built-ins stay out.
        let bots: Vec<keel_proto::bots::Bot> = self
            .bots
            .store
            .bots
            .iter()
            .filter(|bot| !bot.builtin)
            .cloned()
            .collect();
        let bot_keys: Vec<(&str, &str, &str)> = bots
            .iter()
            .map(|bot| (bot.id.as_str(), bot.name.as_str(), bot.tagline.as_str()))
            .collect();
        let mut items: Vec<MentionItem> =
            crate::mention::rank_bots(&bot_keys, query, MENTION_BOT_ROWS)
                .into_iter()
                .map(|ix| MentionItem::Bot(bots[ix].clone()))
                .collect();
        let issues = self
            .repo_issues
            .as_deref()
            .filter(|_| self.issue_repo.is_some())
            .unwrap_or_default();
        let keys: Vec<(u64, &str)> = issues.iter().map(|i| (i.iid, i.title.as_str())).collect();
        items.extend(
            crate::mention::rank_issues(&keys, query, MENTION_ISSUE_ROWS)
                .into_iter()
                .map(|ix| MentionItem::Issue(issues[ix].clone())),
        );
        let cwd = self.mention_root();
        if let Some(paths) = self.projects.mention_paths(
            self.current_chat.as_deref(),
            cwd.as_deref(),
            &self.folder_paths,
        ) {
            items.extend(
                crate::mention::rank(&paths, query, MENTION_ROWS)
                    .into_iter()
                    .map(|p| MentionItem::Path(p.to_string())),
            );
        } else if let Some(paths) = cwd.as_ref().and_then(|r| self.folder_paths.get(r)) {
            items.extend(
                crate::mention::rank(paths, query, MENTION_ROWS)
                    .into_iter()
                    .map(|p| MentionItem::Path(p.to_string())),
            );
        }
        items
    }

    fn active_status(&self) -> Option<ChatStatus> {
        self.current_chat
            .as_ref()
            .and_then(|id| self.state.chats.get(id))
            .map(|c| c.status)
    }

    pub fn handle_primary_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.main_page() == crate::view::main_route::MainPage::Bots
            && self.bots.selected_bot.as_deref().is_none_or(|selected| {
                self.active_bot().map(|b| b.id.as_str()) != Some(selected)
            })
        {
            return; // bot chat is still resolving; never send into the previous session
        }
        if self.projects.home.is_some() || self.draft_project.is_some() {
            if self.creating_chat || self.projects.home != self.draft_project
                || !self.project_target_ready()
            {
                self.report("Not sent", "Wait for the project’s starting folder to be available.");
                cx.notify();
                return;
            }
        }
        if self.external_model_save_pending() {
            self.report("Not sent", "The external agent’s model selection is still being saved.");
            cx.notify();
            return;
        }
        if self.selected_harness_missing() {
            if self.active_status() == Some(ChatStatus::Running)
                && self.composer.read(cx).value().trim().is_empty()
                && self.pending_refs.is_empty() && self.pending_images.is_empty()
            {
                self.handle_interrupt(cx);
            } else {
                self.report("Not sent", format!(
                    "{} is not detected. Install it in Settings → Accounts, then refresh.",
                    self.harness_label(),
                ));
            }
            cx.notify();
            return;
        }
        let draft = self.composer.read(cx).content();
        let inline_tagged = frame_mentions::has_frames(&draft);
        let strip_frames: Vec<keel_proto::design_frames::FrameRef> = self
            .live_refs()
            .filter_map(|item| match item {
                MentionItem::Frame(frame) => Some(frame.clone()),
                _ => None,
            })
            .collect();
        let tagged = inline_tagged || !strip_frames.is_empty();
        let (typed, mut design_refs) = if tagged {
            let owner = self
                .current_chat
                .clone()
                .filter(|chat| self.state.active_tab.as_ref() == Some(chat));
            let resolved = owner.as_deref().and_then(|owner| {
                let editor = self
                    .existing_design_editor(owner)
                    .or_else(|| self.design_editor(window, cx))?;
                let (wire, mut refs) = if inline_tagged {
                    frame_mentions::encode(&draft, owner, |node_id| {
                        editor.read(cx).composer_node(owner, node_id)
                    })
                    .ok()?
                } else {
                    (draft.text().trim().to_owned(), Vec::new())
                };
                for strip in &strip_frames {
                    let Some(live) = editor.read(cx).composer_node(owner, strip.target_node_id())
                    else {
                        return None;
                    };
                    if !live.belongs_to_chat(owner) {
                        return None;
                    }
                    if !refs
                        .iter()
                        .any(|r| r.target_node_id() == live.target_node_id())
                    {
                        refs.push(live);
                    }
                }
                Some((wire, refs))
            });
            let Some((wire, refs)) = resolved else {
                self.report("Not sent", frame_mentions::STALE);
                cx.notify();
                return;
            };
            (wire, refs)
        } else {
            (draft.text().trim().to_owned(), Vec::new())
        };
        let live: Vec<MentionItem> = self.live_refs().cloned().collect();
        let mut text = with_refs(&typed, &live);
        let reply_bot = self
            .reply_draft
            .as_ref()
            .and_then(|reply| reply.bot_id.as_deref());
        let target_bot = send_target(&text, &self.bots.store, reply_bot);
        if !design_refs.is_empty() {
            let footer_entries: Vec<String> = design_refs
                .iter()
                .map(frame_mentions::format_wire_footer_entry)
                .collect();
            let footer = format!(
                "[Design references on this chat's board:\n{}\n]",
                footer_entries
                    .iter()
                    .map(|entry| format!("- {entry}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            if text.is_empty() {
                text = footer;
            } else {
                text.push_str("\n\n");
                text.push_str(&footer);
            }
        }
        if self.attaching > 0 {
            return; // an image is still being stored; sending now would drop it
        }
        let has_images = !self.pending_images.is_empty();
        let Some(chat_id) = self.current_chat.clone() else {
            // No chat yet: create one and send this as its first message.
            if !text.is_empty() || has_images {
                self.clear_composer(window, cx);
                self.create_new_session(Some(text), target_bot, cx);
            }
            return;
        };
        let is_running = self.active_status() == Some(ChatStatus::Running);
        if is_running && self.active_bot().is_some() && !has_images
            && self.reply_draft.is_none() && text.eq_ignore_ascii_case("/status")
        {
            let activity = self.dm_progress_label().unwrap_or_else(|| "Replying".into());
            self.clear_composer(window, cx);
            self.stage_notice(format!("{activity} · {} queued", self.queued_sends.count));
            cx.notify();
            return;
        }
        // A chat keeps its harness; picking another one and sending starts a
        // new chat with it.
        let chat_harness = self
            .state
            .chats
            .get(&chat_id)
            .map(|c| c.harness.clone())
            .unwrap_or_default();
        if !is_running
            && self.reply_draft.is_none()
            && (!text.is_empty() || has_images)
            && !chat_harness.is_empty()
            && !self.selected_harness.is_empty()
            && chat_harness != self.selected_harness
        {
            if tagged {
                self.report("Not sent", frame_mentions::NEW_CHAT);
                cx.notify();
                return;
            }
            self.clear_composer(window, cx);
            self.create_new_session(Some(text), target_bot, cx);
            cx.notify();
            return;
        }
        let has_content = !text.is_empty() || has_images;
        match compute_button_action(is_running, has_content) {
            PrimaryButtonAction::Send if !has_content => {}
            PrimaryButtonAction::Send | PrimaryButtonAction::Queue => {
                let text = match self.reply_draft.take() {
                    Some(reply) => reply.with_message(&text),
                    None => text,
                };
                self.clear_composer(window, cx);
                self.send_chat_text(
                    &chat_id,
                    text,
                    ChatSendSource::Composer,
                    target_bot,
                    std::mem::take(&mut design_refs),
                    cx,
                );
            }
            PrimaryButtonAction::Stop => self.handle_interrupt(cx),
        }
        cx.notify();
    }

    fn clear_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reply_draft = None;
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
        // The cards fold away, as with each one's ×.
        for item in self.live_refs().cloned().collect::<Vec<_>>() {
            self.remove_ref(item, cx);
        }
        self.draft_save = None;
        if let Some(chat) = self.current_chat.clone() {
            self.state.set_draft(&chat, "");
            self.frame_draft_tokens.remove(&chat);
        }
    }

    fn toggle_plan_mode(&mut self, cx: &mut Context<Self>) {
        if !self.selected_harness_supports_plan() { return; }
        let next = !self.plan_on_value();
        if let Some(id) = self.current_chat.clone()
            && let Some(chat) = self.state.chats.get_mut(&id)
        {
            chat.plan_mode = next;
            self.push_chat_options(cx);
        } else {
            self.plan_mode_draft = next;
        }
        cx.notify();
    }

    fn plan_on_value(&self) -> bool {
        if !self.selected_harness_supports_plan() { return false; }
        if let Some(id) = &self.current_chat
            && let Some(chat) = self.state.chats.get(id)
        {
            return chat.plan_mode;
        }
        self.plan_mode_draft
    }

    fn reject_open_plans(&mut self) {
        let ids: Vec<String> = self
            .transcript
            .items
            .iter()
            .filter_map(|item| match &item.block {
                crate::markdown::TranscriptBlock::PlanCard { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        for id in ids {
            if !self.plan_cards.contains_key(&id) {
                let Some(plan) = self.plan_of(&id) else {
                    continue;
                };
                self.plan_cards.insert(
                    id.clone(),
                    crate::plan::CardState::from_plan(&plan, crate::plan::Phase::Ready),
                );
            }
            let Some(entry) = self.plan_cards.get_mut(&id) else {
                continue;
            };
            if entry.phase != crate::plan::Phase::Approved {
                entry.phase = crate::plan::Phase::Rejected;
                entry.expanded = false;
                entry.fade = entry.fade.wrapping_add(1);
            }
        }
    }

    fn plan_of(&self, row_id: &str) -> Option<crate::plan::Plan> {
        self.transcript
            .items
            .iter()
            .find_map(|item| match &item.block {
                crate::markdown::TranscriptBlock::PlanCard { id, plan } if id == row_id => {
                    Some(plan.clone())
                }
                _ => None,
            })
    }

    fn ensure_plan(&mut self, row_id: &str, phase: crate::plan::Phase) -> bool {
        if self.plan_cards.contains_key(row_id) {
            return true;
        }
        let Some(plan) = self.plan_of(row_id) else {
            return false;
        };
        let mode = self
            .current_chat
            .as_ref()
            .and_then(|chat_id| self.plan_approval_modes.get(chat_id).copied())
            .unwrap_or(crate::plan::ApprovalMode::AutoEdit);
        let mut card = crate::plan::CardState::from_plan_with_mode(&plan, phase, mode);
        if let Some(parent_id) = plan.parent_row_id.as_deref()
            && let Some(prev) = self.plan_of(parent_id)
        {
            card.diff_badge = Some(crate::plan::diff_counts(
                &prev.to_markdown(None),
                &plan.to_markdown(None),
            ));
        }
        self.plan_cards.insert(row_id.to_string(), card);
        true
    }

    fn read_plan_inputs(&mut self, row_id: &str, cx: &mut Context<Self>) {
        let Some(card) = self.plan_cards.get(row_id) else {
            return;
        };
        let updates: Vec<(String, Option<String>, Option<String>)> = card
            .steps
            .iter()
            .map(|step| {
                (
                    step.id.clone(),
                    card.title_inputs
                        .get(&step.id)
                        .map(|input| input.read(cx).value().to_string()),
                    card.note_inputs
                        .get(&step.id)
                        .map(|input| input.read(cx).value().to_string()),
                )
            })
            .collect();
        let Some(card) = self.plan_cards.get_mut(row_id) else {
            return;
        };
        let mut empty_title = false;
        for (step_id, title, note) in updates {
            if let Some(step) = card.steps.iter_mut().find(|s| s.id == step_id) {
                if let Some(title) = title {
                    let trimmed = title.trim();
                    if trimmed.is_empty() {
                        empty_title = true;
                    } else {
                        step.title = trimmed.to_string();
                    }
                }
                if let Some(note) = note {
                    step.note = note.trim().to_string();
                }
            }
        }
        card.validation_error = empty_title
            .then(|| "Step titles cannot be empty — previous title kept.".to_string());
    }

    fn fill_plan_inputs(&mut self, row_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((steps, existing_titles, existing_notes)) = self.plan_cards.get(row_id).map(|c| {
            (
                c.steps.clone(),
                c.title_inputs.keys().cloned().collect::<HashSet<_>>(),
                c.note_inputs.keys().cloned().collect::<HashSet<_>>(),
            )
        }) else {
            return;
        };
        let live_ids: HashSet<String> = steps.iter().map(|s| s.id.clone()).collect();
        let mut new_titles = Vec::new();
        let mut new_notes = Vec::new();
        for step in &steps {
            if !existing_titles.contains(&step.id) {
                let title = cx.new(|cx| InputState::new(window, cx).placeholder("Step title"));
                let text = step.title.clone();
                title.update(cx, |input, cx| input.set_value(text, window, cx));
                new_titles.push((step.id.clone(), title));
            }
            if !existing_notes.contains(&step.id) {
                let note = cx.new(|cx| InputState::new(window, cx).placeholder("Note (optional)"));
                let text = step.note.clone();
                note.update(cx, |input, cx| input.set_value(text, window, cx));
                new_notes.push((step.id.clone(), note));
            }
        }
        if let Some(card) = self.plan_cards.get_mut(row_id) {
            card.title_inputs.retain(|id, _| live_ids.contains(id));
            card.note_inputs.retain(|id, _| live_ids.contains(id));
            for (id, inp) in new_titles {
                card.title_inputs.insert(id, inp);
            }
            for (id, inp) in new_notes {
                card.note_inputs.insert(id, inp);
            }
        }
    }

    pub(super) fn plan_action(
        &mut self,
        action: crate::transcript::RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::transcript::RowAction::*;
        match action {
            PlanApprove { row_id, manual } => {
                let mode = self
                    .plan_cards
                    .get(&row_id)
                    .map(|c| c.mode)
                    .unwrap_or(if manual {
                        crate::plan::ApprovalMode::Ask
                    } else {
                        crate::plan::ApprovalMode::AutoEdit
                    });
                self.approve_plan(&row_id, mode, window, cx);
            }
            PlanOpenDrawer { row_id, mode } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.close_menus();
                }
                self.open_plan_drawer(row_id, mode, window, cx);
            }
            PlanEdit { row_id } => {
                if self.ensure_plan(&row_id, crate::plan::Phase::Editing) {
                    if let Some(card) = self.plan_cards.get_mut(&row_id) {
                        card.close_menus();
                        card.edit_backup = Some(card.to_draft());
                        card.validation_error = None;
                        card.phase = crate::plan::Phase::Editing;
                        card.fade = card.fade.wrapping_add(1);
                    }
                    self.fill_plan_inputs(&row_id, window, cx);
                }
            }
            PlanAsk { row_id } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.close_menus();
                }
                let has_annotations = self
                    .plan_cards
                    .get(&row_id)
                    .is_some_and(|c| !c.annotations.is_empty());
                if has_annotations {
                    self.send_plan_annotations(&row_id, window, cx);
                } else {
                    self.plan_revising_row = Some(row_id);
                    self.composer
                        .update(cx, |input, cx| input.focus(window, cx));
                }
            }
            PlanDone { row_id } => {
                self.read_plan_inputs(&row_id, cx);
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.phase = crate::plan::Phase::Ready;
                    card.edit_backup = None;
                    card.title_inputs.clear();
                    card.note_inputs.clear();
                    card.dirty = true;
                    card.fade = card.fade.wrapping_add(1);
                }
                self.persist_plan_draft(&row_id, cx);
            }
            PlanCancelEdit { row_id } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    if let Some(backup) = card.edit_backup.take() {
                        card.apply_draft(backup);
                    }
                    card.phase = crate::plan::Phase::Ready;
                    card.title_inputs.clear();
                    card.note_inputs.clear();
                    card.validation_error = None;
                    card.fade = card.fade.wrapping_add(1);
                }
            }
            PlanAdd { row_id } => {
                self.read_plan_inputs(&row_id, cx);
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    let id = format!("s-{}", uuid::Uuid::new_v4().simple());
                    card.steps.push(crate::plan::EditStep {
                        id,
                        title: "New step".into(),
                        detail: String::new(),
                        note: String::new(),
                        kind: crate::plan::Kind::Edit,
                        targets: Vec::new(),
                    });
                    card.dirty = true;
                }
                self.fill_plan_inputs(&row_id, window, cx);
            }
            PlanDelete { row_id, index } => {
                self.read_plan_inputs(&row_id, cx);
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    if card.steps.len() > 1 && index < card.steps.len() {
                        let removed = card.steps.remove(index);
                        card.title_inputs.remove(&removed.id);
                        card.note_inputs.remove(&removed.id);
                        card.dirty = true;
                    }
                    card.drag_from = None;
                    card.drag_over = None;
                }
                self.fill_plan_inputs(&row_id, window, cx);
            }
            PlanCycleKind { row_id, index } => {
                self.read_plan_inputs(&row_id, cx);
                if let Some(card) = self.plan_cards.get_mut(&row_id)
                    && let Some(step) = card.steps.get_mut(index)
                {
                    step.kind = step.kind.cycle();
                    card.dirty = true;
                }
            }
            PlanMove { row_id, from, to } => {
                self.read_plan_inputs(&row_id, cx);
                if let Some(card) = self.plan_cards.get_mut(&row_id)
                    && from != to
                    && from < card.steps.len()
                    && to < card.steps.len()
                {
                    let step = card.steps.remove(from);
                    card.steps.insert(to, step);
                    card.dirty = true;
                }
            }
            PlanDrag { row_id, index } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.drag_from = Some(index);
                    card.drag_over = Some(index);
                }
            }
            PlanDrop { row_id, index } => {
                self.read_plan_inputs(&row_id, cx);
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.drag_over = None;
                    if let Some(from) = card.drag_from.take()
                        && from != index
                        && from < card.steps.len()
                        && index < card.steps.len()
                    {
                        let step = card.steps.remove(from);
                        card.steps.insert(index, step);
                        card.dirty = true;
                    }
                }
            }
            PlanToggle { row_id } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.expanded = !card.expanded;
                    card.fade = card.fade.wrapping_add(1);
                }
            }
            PlanToggleSteps { row_id } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.show_all_steps = !card.show_all_steps;
                }
            }
            PlanToggleTargets { row_id, step_ix } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    if card.expanded_targets.contains(&step_ix) {
                        card.expanded_targets.remove(&step_ix);
                    } else {
                        card.expanded_targets.insert(step_ix);
                    }
                }
            }
            PlanToggleModeMenu { row_id } => {
                if self.ensure_plan(&row_id, crate::plan::Phase::Ready)
                    && let Some(card) = self.plan_cards.get_mut(&row_id)
                {
                    card.show_overflow_menu = false;
                    card.show_mode_menu = !card.show_mode_menu;
                }
            }
            PlanToggleOverflowMenu { row_id } => {
                if self.ensure_plan(&row_id, crate::plan::Phase::Ready)
                    && let Some(card) = self.plan_cards.get_mut(&row_id)
                {
                    card.show_mode_menu = false;
                    card.show_overflow_menu = !card.show_overflow_menu;
                }
            }
            PlanToggleFreshContext { row_id } => {
                if self.ensure_plan(&row_id, crate::plan::Phase::Ready)
                    && let Some(card) = self.plan_cards.get_mut(&row_id)
                {
                    card.fresh_context = !card.fresh_context;
                }
                self.persist_plan_draft(&row_id, cx);
            }
            PlanCloseMenus { row_id } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.close_menus();
                }
            }
            PlanSetManual { row_id, manual } => {
                let mode = if manual {
                    crate::plan::ApprovalMode::Ask
                } else {
                    crate::plan::ApprovalMode::AutoEdit
                };
                if self.ensure_plan(&row_id, crate::plan::Phase::Ready)
                    && let Some(card) = self.plan_cards.get_mut(&row_id)
                {
                    card.set_mode(mode);
                    card.show_mode_menu = false;
                }
                if let Some(chat_id) = self.current_chat.clone() {
                    self.plan_approval_modes.insert(chat_id, mode);
                }
                self.persist_plan_draft(&row_id, cx);
            }
            PlanSetMode { row_id, mode } => {
                if self.ensure_plan(&row_id, crate::plan::Phase::Ready)
                    && let Some(card) = self.plan_cards.get_mut(&row_id)
                {
                    card.set_mode(mode);
                    card.show_mode_menu = false;
                }
                if let Some(chat_id) = self.current_chat.clone() {
                    self.plan_approval_modes.insert(chat_id, mode);
                }
                self.persist_plan_draft(&row_id, cx);
            }
            PlanSaveWorkspace { row_id } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.close_menus();
                }
                self.save_plan_to_workspace(&row_id, cx);
            }
            PlanCopyMarkdown { row_id } => {
                if let Some(card) = self.plan_cards.get_mut(&row_id) {
                    card.close_menus();
                }
                self.copy_plan_markdown(&row_id, cx);
            }
            PlanDiscard { row_id } => {
                if self.ensure_plan(&row_id, crate::plan::Phase::Ready)
                    && let Some(card) = self.plan_cards.get_mut(&row_id)
                {
                    card.close_menus();
                    card.phase = crate::plan::Phase::Rejected;
                    card.expanded = false;
                    card.fade = card.fade.wrapping_add(1);
                }
                if self.plan_revising_row.as_deref() == Some(row_id.as_str()) {
                    self.plan_revising_row = None;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Scoped strictly to the active chat's `transcript.items` so pending plans
    /// in another chat never leak into prompt suggestions, design chat badges,
    /// or `Cmd+Enter` approval.
    pub(super) fn is_plan_pending(&self) -> bool {
        for item in self.transcript.items.iter() {
            if let crate::markdown::TranscriptBlock::PlanCard { id, .. } = &item.block {
                let phase = self
                    .plan_cards
                    .get(id)
                    .map(|c| c.phase)
                    .unwrap_or(crate::plan::Phase::Ready);
                if matches!(
                    phase,
                    crate::plan::Phase::Ready
                        | crate::plan::Phase::Editing
                        | crate::plan::Phase::Streaming
                ) {
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn pending_plan_row_id(&self) -> Option<String> {
        for item in self.transcript.items.iter().rev() {
            if let crate::markdown::TranscriptBlock::PlanCard { id, .. } = &item.block {
                let phase = self
                    .plan_cards
                    .get(id)
                    .map(|c| c.phase)
                    .unwrap_or(crate::plan::Phase::Ready);
                if matches!(
                    phase,
                    crate::plan::Phase::Ready | crate::plan::Phase::Editing
                ) {
                    return Some(id.clone());
                }
            }
        }
        None
    }

    pub(super) fn approve_pending_plan(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Never hijack Cmd+Enter while the user is typing revision feedback!
        if !self.composer.read(cx).value().trim().is_empty() {
            return false;
        }
        let Some(row_id) = self.pending_plan_row_id() else {
            return false;
        };
        if self
            .plan_cards
            .get(&row_id)
            .is_some_and(|c| c.phase == crate::plan::Phase::Editing)
        {
            return false;
        }
        let mode = self
            .plan_cards
            .get(&row_id)
            .map(|c| c.mode)
            .or_else(|| {
                self.current_chat
                    .as_ref()
                    .and_then(|chat_id| self.plan_approval_modes.get(chat_id).copied())
            })
            .unwrap_or(crate::plan::ApprovalMode::AutoEdit);
        if let Some(card) = self.plan_cards.get_mut(&row_id) {
            card.fade = 0; // No animation on keyboard actions!
        }
        self.approve_plan(&row_id, mode, window, cx);
        true
    }

    fn approve_plan(
        &mut self,
        row_id: &str,
        mode: crate::plan::ApprovalMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current_chat.is_none() || self.client.is_none() {
            return;
        }
        let Some(plan) = self.plan_of(row_id) else {
            return;
        };
        self.read_plan_inputs(row_id, cx);
        if !self.ensure_plan(row_id, crate::plan::Phase::Ready) {
            return;
        }
        let Some(card) = self.plan_cards.get_mut(row_id) else {
            return;
        };
        if card.steps.is_empty() || !card.phase.buttons_enabled() {
            return;
        }
        let fresh_context = card.fresh_context;
        let include_notes = !card.annotations.is_empty();
        let step_titles: Vec<String> = card.steps.iter().map(|s| s.title.clone()).collect();
        let step_count = step_titles.len();
        let text = crate::plan::ApprovedPlan::from_card(row_id, &plan, card, include_notes)
            .execution_prompt();
        card.phase = crate::plan::Phase::Approved;
        card.close_menus();
        card.expanded = false;
        card.title_inputs.clear();
        card.note_inputs.clear();
        card.dirty = false;
        card.progress = Some((0, step_count));
        card.fade = card.fade.wrapping_add(1);
        let perm = mode.to_permission();
        self.selected_permission = perm;
        self.plan_revising_row = None;
        if let Some(id) = self.current_chat.clone() {
            self.plan_approval_modes.insert(id.clone(), mode);
            if let Some(chat) = self.state.chats.get_mut(&id) {
                chat.plan_mode = false;
                chat.permission = perm.as_str().to_string();
            }
        } else {
            self.plan_mode_draft = false;
        }
        // Immediately seed the live composer_todo progress tray from the approved steps.
        self.todo_state
            .seed_from_plan(format!("plan-approved-{row_id}"), step_titles);
        self.push_chat_options(cx);
        self.dev_plan_lock = false;
        if let Some(chat_id) = self.current_chat.clone() {
            self.composer
                .update(cx, |input, cx| input.set_value("", window, cx));
            if fresh_context && let Some(client) = self.client.clone() {
                let cid = chat_id.clone();
                let rid = row_id.to_string();
                let msg_id = uuid::Uuid::new_v4().to_string();
                let cmd = keel_proto::UserCommand::Send {
                    command_id: new_command_id(),
                    message_id: msg_id,
                    text,
                    attachments: Vec::new(),
                    target_bot: None,
                    design_refs: Vec::new(),
                    shown: false,
                };
                self.start_prompt_loader(&cid, None, "");
                cx.spawn(async move |this, cx| {
                    let _ = client
                        .call("clear_native_session", serde_json::json!({ "chat_id": cid }))
                        .await;
                    let _ = client.queue_command(&cid, cmd).await;
                    let _ = this.update(cx, |this, cx| {
                        this.plan_panel.status_banner =
                            Some(("Started execution in a fresh context".into(), false));
                        let _ = rid;
                        cx.notify();
                    });
                })
                .detach();
            } else {
                self.send_text(&chat_id, text, false, None, cx);
            }
        }
        cx.notify();
    }

    /// The engine publishes the user bubble when this send starts, not when it
    /// is submitted. Until then it belongs to the queue, not the transcript.
    fn send_text(
        &mut self,
        chat_id: &str,
        text: String,
        shown: bool,
        target_bot: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let source = if shown {
            ChatSendSource::Explicit(Vec::new())
        } else {
            ChatSendSource::Hidden
        };
        self.send_chat_text(chat_id, text, source, target_bot, Vec::new(), cx);
    }

    fn send_chat_text(
        &mut self,
        chat_id: &str,
        text: String,
        source: ChatSendSource,
        target_bot: Option<String>,
        design_refs: Vec<keel_proto::design_frames::FrameRef>,
        cx: &mut Context<Self>,
    ) {
        let shown = !matches!(source, ChatSendSource::Hidden);
        let mut text = text;
        if shown {
            let trimmed = text.trim();
            if trimmed == "/plan" {
                self.select_plan(cx);
                return;
            }
            if let Some(rest) = trimmed.strip_prefix("/plan ") {
                self.select_plan(cx);
                text = rest.trim().to_string();
            }
            if let Some(rev_row) = self.plan_revising_row.take()
                && let Some(plan) = self.plan_of(&rev_row)
            {
                let prefix = format!(
                    "[Revising plan \"{}\" (v{}). Keep Plan mode on and emit v{} via `keel-ui__show_plan`.]\n\n",
                    plan.title,
                    plan.version,
                    plan.version + 1
                );
                text = format!("{prefix}{text}");
            } else if !self.plan_on_value() {
                self.reject_open_plans();
            }
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.invalidate_suggestion();
        let message_id = uuid::Uuid::new_v4().to_string();
        let images = match source {
            ChatSendSource::Composer => std::mem::take(&mut self.pending_images),
            ChatSendSource::Explicit(images) => images,
            ChatSendSource::Hidden => Vec::new(),
        };
        let attachments: Vec<keel_proto::Attachment> =
            images.iter().map(|p| p.attachment.clone()).collect();
        self.close_images_row(images.clone(), cx);
        if shown {
            self.submitted_sends
                .insert(message_id.clone(), target_bot.clone());
            self.dm_find = None;
            self.dm_find_fx.cut();
            self.transcript.on_own_send();
        } else if self.active_status() != Some(ChatStatus::Running) {
            self.last_sent_prompt = Some((chat_id.to_string(), text.clone()));
            self.start_prompt_loader(chat_id, None, "");
        }
        let cmd = keel_proto::UserCommand::Send {
            command_id: new_command_id(),
            message_id: message_id.clone(),
            text,
            attachments,
            shown,
            target_bot,
            design_refs,
        };
        // Dr. Keelee can create a DM without a model. Save the chip's pick
        // before queueing so the first turn cannot race a detached options RPC.
        let options = self.state.chats.get(chat_id).and_then(|chat| {
            initial_dm_options(
                chat,
                self.current_chat.as_deref() == Some(chat_id) && self.active_bot().is_some(),
                &self.selected_harness,
                self.selected_harness_is_external(),
                &self.selected_model,
                &self.selected_effort,
            )
        });
        let chat_id = chat_id.to_string();
        cx.spawn(async move |this, cx| {
            let sent = async {
                if let Some(params) = options {
                    client.call("set_chat_options", params).await?;
                }
                client.queue_command(&chat_id, cmd).await
            }
            .await;
            let error = match sent {
                Ok(status) if status == "rejected" => {
                    Some("the engine rejected the message".into())
                }
                Ok(_) => None,
                Err(err) => Some(err),
            };
            if let Some(err) = error {
                let _ = this.update(cx, |this, cx| {
                    this.submitted_sends.remove(&message_id);
                    this.restore_images(Some(chat_id.clone()), images);
                    this.report("send failed", err);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn start_prompt_loader(&mut self, chat_id: &str, target_bot: Option<String>, text: &str) {
        let mut pending: Vec<String> = Vec::new();
        if let Some(bot_id) = target_bot.filter(|id| !id.is_empty()) {
            pending.push(bot_id);
        } else if self.active_bot().is_none() {
            let created = self.bots.store.bots.iter().filter(|b| !b.builtin);
            for bot in keel_proto::bots::addressed_bots(text, created) {
                if !pending.iter().any(|id| id == &bot.id) {
                    pending.push(bot.id.clone());
                }
            }
        }
        if !pending.is_empty() {
            self.pending_target_bots
                .insert(chat_id.to_string(), pending);
        } else {
            self.pending_target_bots.remove(chat_id);
        }
        self.awaiting_first_output = true;
        self.loader_verbs = &["Thinking"];
        let now = std::time::Instant::now();
        self.step_line = Some(next_step_line(None, "Thinking", now));
        self.loader_seed = (now, uuid::Uuid::new_v4().as_u128() as usize);
    }

    /// The latest assistant turn can show choices before it is ready for a click.
    pub(super) fn choice_turn(&self) -> Option<crate::choices::ChoiceTurn> {
        let ready = !matches!(
            self.active_status(),
            Some(ChatStatus::Running | ChatStatus::AwaitingInput)
        );
        let last = self.msg_order.len().checked_sub(1)?;
        let last_bot_id = self
            .messages
            .get(&self.msg_order[last])
            .and_then(|e| e.bot_id.clone());
        let assistant = |m: &String| {
            self.messages
                .get(m)
                .is_some_and(|e| e.role == "assistant" && e.bot_id == last_bot_id)
        };
        if !assistant(&self.msg_order[last]) {
            return None;
        }
        let (start, _) = turn_span(&self.msg_order, last, assistant);
        Some(crate::choices::ChoiceTurn {
            message_id: self.msg_order[start].clone(),
            ready,
        })
    }

    /// A choice button: sends its option as the next message, if the chat is
    /// still idle (a click can race a turn the user started another way).
    pub(super) fn choose(&mut self, text: String, teammate_message: Option<String>, cx: &mut Context<Self>) {
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        if matches!(
            self.active_status(),
            Some(ChatStatus::Running | ChatStatus::AwaitingInput)
        ) {
            return;
        }
        let recipient = if let Some(id) = teammate_message {
            if !self.choice_turn().is_some_and(|turn| turn.ready && turn.message_id == id) {
                return;
            }
            self.messages.get(&id).and_then(|m| m.bot_id.clone())
        } else {
            None
        };
        self.send_text(&chat_id, text, true, recipient, cx);
        cx.notify();
    }

    /// A code block's Run: the command in a new terminal tab in the chat's
    /// folder. A risky one is armed by the first click and runs on a second
    /// within a few seconds.
    pub(super) fn run_command(
        &mut self,
        row_id: String,
        command: String,
        risky: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const ARMED_FOR: std::time::Duration = std::time::Duration::from_secs(4);
        if risky && !self.armed_runs.contains(&row_id) {
            self.armed_runs.insert(row_id.clone());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ARMED_FOR).await;
                let _ = this.update(cx, |this, cx| {
                    if this.armed_runs.remove(&row_id) {
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        self.armed_runs.remove(&row_id);
        self.run_in_terminal(command, window, cx);
        cx.notify();
    }

    /// A diagram node: the composer starts a question about it, for the user
    /// to finish. Nothing is sent.
    pub(super) fn ask_about(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("About \"{label}\": ");
        self.composer.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn retry_last_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        let text = self.state.draft(&chat_id);
        let text = if text.is_empty() {
            self.last_sent_prompt
                .as_ref()
                .filter(|(c, _)| c == &chat_id)
                .map(|(_, t)| t.clone())
                .unwrap_or_default()
        } else {
            text
        };
        if text.is_empty() {
            return;
        }
        self.clear_composer(window, cx);
        self.send_text(&chat_id, text, true, None, cx);
    }

    pub(super) fn start_fresh_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        let text = self.state.draft(&chat_id);
        let text = if text.is_empty() {
            self.last_sent_prompt
                .as_ref()
                .filter(|(c, _)| c == &chat_id)
                .map(|(_, t)| t.clone())
                .unwrap_or_default()
        } else {
            text
        };
        if text.is_empty() {
            return;
        }
        self.clear_composer(window, cx);
        if let Some(client) = self.client.clone() {
            let cid = chat_id.clone();
            cx.spawn(async move |this, cx| {
                let _ = client
                    .call(
                        "clear_native_session",
                        serde_json::json!({ "chat_id": cid }),
                    )
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.send_text(&cid, text, true, None, cx);
                });
            })
            .detach();
        } else {
            self.send_text(&chat_id, text, true, None, cx);
        }
    }

    /// Refresh an MR card's live snapshot from GitLab and persist it in the session doc.
    pub(super) fn refresh_mr_card(
        &mut self,
        row_id: String,
        message_id: String,
        part_id: String,
        cx: &mut Context<Self>,
    ) {
        use crate::transcript::CardFetchUi;
        let (Some(chat_id), Some(client)) = (self.current_chat.clone(), self.client.clone()) else {
            return;
        };
        if matches!(self.mr_fetches.get(&row_id), Some(CardFetchUi::Refreshing)) {
            return;
        }
        self.mr_fetches
            .insert(row_id.clone(), CardFetchUi::Refreshing);
        cx.spawn(async move |this, cx| {
            let params = serde_json::json!({
                "chat_id": chat_id,
                "message_id": message_id,
                "part_id": part_id,
            });
            let res = client.call("refresh_mr", params).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.mr_fetches.remove(&row_id);
                    }
                    Err(err) => {
                        this.mr_fetches
                            .insert(row_id, CardFetchUi::Failed(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Hydrates any unloaded MR cards (`snap.state` empty) in the active chat once per transcript revision.
    pub(super) fn mr_hydrate_cards(&mut self, cx: &mut Context<Self>) {
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        let items_gen = self.transcript.items_gen();
        if self.mr_hydrated_for.as_ref() == Some(&(chat_id.clone(), items_gen)) {
            return;
        }
        self.mr_hydrated_for = Some((chat_id.clone(), items_gen));
        let pending: Vec<(String, String, String)> = self
            .transcript
            .items
            .iter()
            .filter_map(|item| match &item.block {
                crate::markdown::TranscriptBlock::MrCard {
                    card,
                    message_id,
                    part_id,
                    ..
                } if !card.snap.is_loaded() => Some((
                    item.row_id().to_string(),
                    message_id.clone(),
                    part_id.clone(),
                )),
                _ => None,
            })
            .filter(|(_, message_id, part_id)| {
                self.mr_auto_hydrated
                    .insert(format!("{chat_id}|{message_id}|{part_id}"))
            })
            .collect();
        for (row_id, message_id, part_id) in pending {
            self.refresh_mr_card(row_id, message_id, part_id, cx);
        }
    }

    /// An MR card's Merge button. The first click arms it for a few seconds;
    /// a second one asks the engine to merge, which checks the MR live and
    /// rewrites the card (merged) on success.
    pub(super) fn merge_mr(
        &mut self,
        row_id: String,
        message_id: String,
        part_id: String,
        cx: &mut Context<Self>,
    ) {
        use crate::transcript::MergeUi;
        const ARMED_FOR: std::time::Duration = std::time::Duration::from_secs(4);
        let (Some(chat_id), Some(client)) = (self.current_chat.clone(), self.client.clone()) else {
            return;
        };
        match self.mr_merges.get(&row_id) {
            Some(MergeUi::Merging) => return,
            Some(MergeUi::Armed) => {
                self.mr_merges.insert(row_id.clone(), MergeUi::Merging);
                cx.spawn(async move |this, cx| {
                    let params = serde_json::json!({ "chat_id": chat_id, "message_id": message_id, "part_id": part_id });
                    let res = client.call("merge_mr", params).await;
                    let _ = this.update(cx, |this, cx| {
                        match res {
                            Ok(_) => {
                                this.mr_merges.remove(&row_id);
                            }
                            Err(err) => {
                                this.mr_merges.insert(row_id, MergeUi::Failed(err.to_string()));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            None | Some(MergeUi::Failed(_)) => {
                self.mr_merges.insert(row_id.clone(), MergeUi::Armed);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(ARMED_FOR).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.mr_merges.get(&row_id) == Some(&MergeUi::Armed) {
                            this.mr_merges.remove(&row_id);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn freeze_regular_reply(&mut self) -> Option<String> {
        if self.active_bot().is_some() || self.active_run_bot().is_some() {
            return None;
        }
        let last = self.msg_order.len().checked_sub(1)?;
        let regular = |id: &String| self.messages.get(id)
            .is_some_and(|m| m.role == "assistant" && m.bot_id.is_none());
        let start = if regular(&self.msg_order[last]) {
            turn_span(&self.msg_order, last, regular).0
        } else if self.messages.get(&self.msg_order[last])
            .is_some_and(|m| matches!(m.role.as_str(), "user" | "control")) {
            last + 1
        } else {
            return None;
        };
        let anchor = start.checked_sub(1).map(|i| self.msg_order[i].clone()).unwrap_or_default();
        if self.stopped_replies.contains_key(&anchor) {
            return None;
        }
        let head = self.msg_order.get(start);
        let mut published = Vec::new();
        if let Some(head) = head {
            for row in std::rc::Rc::make_mut(&mut self.transcript.items).iter_mut()
                .filter(|row| row.message_id == *head && row.leaving.is_none() && is_reply_content(&row.block))
            {
                row.activity_paint = None;
                row.enter = None;
                published.push(row.block.clone());
            }
            self.transcript.bump_items();
        }
        self.stopped_replies.insert(anchor.clone(), published.into());
        Some(anchor)
    }

    pub fn handle_interrupt(&mut self, cx: &mut Context<Self>) {
        let (Some(chat_id), Some(client)) = (self.current_chat.clone(), self.client.clone()) else {
            return;
        };
        if let Some(panel) = self.question_panels.remove(&chat_id) {
            self.begin_question_exit(chat_id.clone(), panel, None);
        }
        let frozen = self.freeze_regular_reply();
        let cmd = keel_proto::UserCommand::Interrupt {
            command_id: new_command_id(),
        };
        cx.spawn(async move |this, cx| {
            let error = match client.queue_command(&chat_id, cmd).await {
                Ok(status) if status == "rejected" => "The turn could not be stopped.".to_owned(),
                Err(error) => format!("Couldn’t send Stop: {error}"),
                _ => return,
            };
            let _ = this.update(cx, |this, cx| {
                if this.current_chat.as_ref() != Some(&chat_id) {
                    return;
                }
                if let Some(anchor) = frozen {
                    this.stopped_replies.remove(&anchor);
                    if let Some(last) = this.msg_order.last().cloned() {
                        this.publish_rows(&last);
                    }
                }
                this.stage_notice(error);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn can_stop_subagent(&self, record: &serde_json::Value) -> bool {
        self.client.is_some()
            && self.current_chat.as_ref().and_then(|id| self.state.chats.get(id)).is_some_and(|chat|
                chat.harness == "keel" && matches!(chat.status, ChatStatus::Running | ChatStatus::AwaitingInput))
            && crate::subagent_state::ChildState::parse(record["status"].as_str().unwrap_or_default()).live()
    }

    /// Stop one running subagent; the turn and its other subagents go on.
    pub(super) fn stop_subagent(&mut self, subagent_id: &str, cx: &mut Context<Self>) {
        let (Some(chat_id), Some(client)) = (self.current_chat.clone(), self.client.clone()) else {
            return;
        };
        if !self.subagents.get(subagent_id).is_some_and(|r| self.can_stop_subagent(r))
            || !self.subagent_stops.insert(subagent_id.to_owned()) { return; }
        let worker = subagent_id.to_owned();
        let cmd = keel_proto::UserCommand::StopSubagent {
            command_id: new_command_id(),
            subagent_id: subagent_id.to_string(),
        };
        cx.spawn(async move |this, cx| {
            let error = match client.queue_command(&chat_id, cmd).await {
                Ok(status) if status == "rejected" => Some("The worker is no longer available to stop.".to_owned()),
                Ok(status) if status == "queued" => Some("Stop is queued for the host. The worker has not confirmed it.".to_owned()),
                Err(e) => Some(format!("Couldn’t send Stop: {e}")),
                _ => None,
            };
            if let Some(message) = error {
                let _ = this.update(cx, |this, cx| {
                    if this.current_chat.as_deref() == Some(chat_id.as_str()) {
                        this.subagent_stops.remove(&worker);
                        this.stage_notice(message); cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    // ── Questions ───────────────────────────────────────────────────────

    /// Send the answers and show a check on the selected button or row.
    fn finish_question(
        &mut self,
        question_id: String,
        answers: Vec<keel_proto::UserInputAnswer>,
        chosen: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let (Some(chat_id), Some(client)) = (self.current_chat.clone(), self.client.clone()) else {
            return;
        };
        if let Some(panel) = self.question_panels.remove(&chat_id) {
            self.begin_question_exit(chat_id.clone(), panel, chosen);
        }
        let cmd = keel_proto::UserCommand::Answer {
            command_id: new_command_id(),
            question_id,
            answers,
        };
        cx.spawn(async move |_, _| {
            let _ = client.queue_command(&chat_id, cmd).await;
        })
        .detach();
        cx.notify();
    }

    fn with_panel<R>(
        &mut self,
        f: impl FnOnce(&mut QuestionPanelState) -> R,
    ) -> Option<(String, R)> {
        let chat = self.current_chat.clone()?;
        let panel = self.question_panels.get_mut(&chat)?;
        let out = f(panel);
        Some((panel.question_id.clone(), out))
    }

    pub(super) fn current_panel(&self) -> Option<&QuestionPanelState> {
        self.current_chat
            .as_ref()
            .and_then(|c| self.question_panels.get(c))
    }

    /// Answer with option `ix` of the current question; `chosen` is the
    /// button or row that shows the check.
    pub(super) fn answer_option(
        &mut self,
        ix: usize,
        chosen: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some((qid, Some(answers))) = self.with_panel(|p| p.pick(ix)) {
            self.finish_question(qid, answers, chosen, cx);
        }
        self.focus_question = true;
        cx.notify();
    }

    pub fn handle_question_answer(&mut self, digit: usize, cx: &mut Context<Self>) {
        if let Some(ix) = digit.checked_sub(1) {
            self.answer_option(ix, Some(ix), cx);
        }
    }

    pub(super) fn submit_checked(&mut self, cx: &mut Context<Self>) {
        if let Some((qid, Some(answers))) = self.with_panel(|p| p.submit_checked()) {
            self.finish_question(qid, answers, None, cx);
        }
        self.focus_question = true;
        cx.notify();
    }

    pub(super) fn open_other(&mut self, cx: &mut Context<Self>) {
        self.with_panel(|p| {
            p.other_open = true;
            p.focus = p.current_question().map_or(0, |q| q.options.len());
        });
        self.focus_question = true;
        cx.notify();
    }

    fn skip_question(&mut self, cx: &mut Context<Self>) {
        if let Some((qid, Some(answers))) = self.with_panel(|p| p.escape()) {
            self.finish_question(qid, answers, None, cx);
        }
        self.focus_question = true;
        cx.notify();
    }

    pub(super) fn skip_all_questions(&mut self, cx: &mut Context<Self>) {
        if let Some((qid, Some(answers))) = self.with_panel(|p| p.skip_all_optional()) {
            self.finish_question(qid, answers, None, cx);
        }
        self.focus_question = true;
        cx.notify();
    }

    pub(super) fn jump_question_page(&mut self, page: usize, cx: &mut Context<Self>) {
        self.with_panel(|p| p.jump_to_page(page));
        self.focus_question = true;
        cx.notify();
    }

    fn submit_question_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.question_input.read(cx).value().to_string();
        if text.trim().is_empty() && self.current_panel().is_some_and(|p| p.other_open) {
            return;
        }
        let Some((qid, done)) = self.with_panel(|p| {
            if p.needs_text() {
                Some(p.submit_text(&text))
            } else {
                None
            }
        }) else {
            return;
        };
        let Some(done) = done else {
            return;
        };
        self.question_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        if let Some(answers) = done {
            self.finish_question(qid, answers, None, cx);
        }
        self.focus_question = true;
        cx.notify();
    }

    /// Card keys. Permission: 1/2/3 left to right (Allow, Allow always,
    /// Deny), Enter = focused (Allow), Cmd+Enter = Allow always, Esc = Deny,
    /// Tab/arrows move the focus. Question: digits pick (multi: toggle),
    /// O = Other…, Enter chooses, Esc skips an optional one. Cmd+. stops.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_blocking_overlay() {
            return;
        }
        // A key pressed on the canvas or in its controls must not pick an
        // approval in the floating dock.
        if self.floating_chat_full_view()
            && !self.focus_handle.is_focused(window)
            && !self
                .question_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return;
        }
        use crate::approval::{
            CardKey, parse_key, permission_buttons, permission_key, question_key,
        };
        let Some(chat) = self.current_chat.clone() else {
            return;
        };
        let Some(panel) = self.question_panels.get(&chat).cloned() else {
            // Keep approval shortcuts local until the composer is interactive.
            if self.question_exit_showing()
                && matches!(
                    event.keystroke.key.as_str(),
                    "enter" | "escape" | "1" | "2" | "3"
                )
            {
                cx.stop_propagation();
            }
            return;
        };
        let Some(question) = panel.current_question().cloned() else {
            return;
        };
        let ks = &event.keystroke;
        let m = ks.modifiers;
        if m.platform && ks.key == "." {
            cx.stop_propagation();
            self.handle_interrupt(cx);
            return;
        }
        if panel.needs_text() {
            // The field takes the keys; Escape closes "Other…" or skips.
            if ks.key == "escape" {
                cx.stop_propagation();
                if panel.other_open {
                    self.with_panel(|p| p.other_open = false);
                    self.focus_question = true;
                    window.focus(&self.focus_handle, cx);
                    cx.notify();
                } else {
                    self.skip_question(cx);
                }
            }
            return;
        }
        if m.control
            || m.alt
            || m.function
            || (m.shift && ks.key != "tab")
            || (m.platform && ks.key != "enter")
        {
            return;
        }
        let Some(key) = parse_key(&ks.key, m.shift) else {
            return;
        };
        let action = if question.is_permission() {
            // A newly arrived external request cannot inherit Enter/Space (or
            // a digit) from the user’s typing. Explicit navigation or clicking
            // is required before a permissive keyboard action.
            if Self::external_permission(&question.id) && !panel.keyboard
                && matches!(key, crate::approval::Key::Enter | crate::approval::Key::Space | crate::approval::Key::Digit(_))
            {
                cx.stop_propagation();
                return;
            }
            let buttons = permission_buttons(&question);
            permission_key(&buttons, panel.focus, key, m.platform).map(|a| match a {
                // Buttons index into the role-ordered row; answer with the option behind it.
                CardKey::Pick(b) => (CardKey::Pick(buttons[b].option), Some(b)),
                other => (other, None),
            })
        } else {
            question_key(&question, panel.focus, panel.checked.len(), key, m.platform)
                .map(|a| (a, None))
        };
        let Some((action, button)) = action else {
            return;
        };
        cx.stop_propagation();
        match action {
            CardKey::Pick(option) => {
                let chosen = button.or(Some(option));
                self.with_panel(|p| p.keyboard = true);
                self.answer_option(option, chosen, cx);
            }
            CardKey::Focus(ix) => {
                self.with_panel(|p| {
                    p.focus = ix;
                    p.keyboard = true;
                });
                cx.notify();
            }
            CardKey::Toggle(ix) => {
                self.with_panel(|p| {
                    p.toggle(ix);
                    p.focus = ix;
                });
                cx.notify();
            }
            CardKey::Submit => self.submit_checked(cx),
            CardKey::OpenOther => self.open_other(cx),
            CardKey::Skip => self.skip_question(cx),
        }
    }

    // ── Sessions, spaces, chats ─────────────────────────────────────────

    /// Open the new-chat screen using the active chat's folder when configured.
    pub(super) fn start_new_chat(&mut self, cx: &mut Context<Self>) {
        if self.state.inherit_active_chat_folder() {
            self.projects.picked = self
                .state
                .active_tab
                .as_deref()
                .filter(|_| !self.state.new_chat_no_project)
                .and_then(|chat| self.projects.chat_project_id(chat));
            self.create_error = None;
        }
        self.create_new_session(None, None, cx);
    }

    /// "+" / ⌘N: the new-chat screen. The chat itself is created on the
    /// first send, in the folder picked there (or the filtered / newest
    /// space); with no folder, in an isolated per-chat scratch directory.
    pub fn create_new_session(
        &mut self,
        first_message: Option<String>,
        target_bot: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.close_menus(cx);
        match (self.state.target_space_for_new_session(), first_message) {
            (Some(space), Some(text)) if !self.state.is_scratch_space(&space) => {
                self.create_chat_in(space.id, space.path, Some(text), target_bot, cx);
            }
            (Some(_), Some(text)) | (None, Some(text)) => {
                self.create_no_project_chat(text, target_bot, cx)
            }
            (_, None) => {
                self.close_pages();
                self.finish_settings_exit(cx);
                self.state.active_tab = None;
                cx.notify();
            }
        }
    }

    /// Route changes cut the old page and its Settings scrim together.
    pub(super) fn close_pages(&mut self) {
        self.begin_settings_exit(false);
        self.main_page = main_route::MainPage::Chat;
        self.projects.close_home(&mut self.state);
        self.projects.folder_card = None;
        self.skills.modal_skill = None;
        self.skills.modal_catalog = None;
        self.skills.creator_menu_open = false;
        self.skills.category_menu_open = false;
        self.clear_installed_mcp_overflow();
        self.mcp.clear_detail();
        self.bots.pending_starter = None;
        self.bots.selected_bot = None;
        self.bots.show_header_menu = false;
        self.bots.card_menu_bot = None;
        self.automations.draft = None;
        self.automations.memory_draft = None;
        self.automations.draft_leaving = None;
        self.automations.memory_leaving = None;
    }

    pub(super) fn begin_settings_exit(&mut self, animate: bool) {
        if !self.settings_surface.is_open() {
            if !animate || self.reduced() {
                self.settings_surface.begin_close(None);
            }
            return;
        }
        self.api_key_edit = None;
        self.api_key_closing = None;
        self.account_confirm = None;
        self.custom.form = None;
        self.custom.closing = None;
        self.custom.leaving = None;
        self.memory.open = false;
        self.memory.transition = None;
        self.memory.modal = None;
        self.memory.modal_leaving = None;
        self.memory.confirm = None;
        self.show_sound_menu = false;
        self.shortcut_recording = None;
        self.shortcut_reset_confirm = None;
        self.menus_open.remove("sound-list");
        self.menus_leaving.remove("sound-list");

        let generation = if animate && !self.reduced() {
            self.settings_gen += 1;
            Some(self.settings_gen)
        } else {
            None
        };
        self.settings_surface.begin_close(generation);
    }

    /// Unmount a settings exit once its sheet-close has had time to play.
    /// Call once per close, from the site that has a context.
    pub(super) fn finish_settings_exit(&mut self, cx: &mut Context<Self>) {
        let Some(n) = self.settings_surface.leaving() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::MODAL_OUT)
                .await;
            let _ = this.update(cx, |this, cx| this.clear_settings_exit(n, cx));
        })
        .detach();
    }

    /// Drop a finished settings exit, unless a newer one replaced it.
    fn clear_settings_exit(&mut self, n: u64, cx: &mut Context<Self>) {
        if self.settings_surface.finish_close(n) {
            cx.notify();
        }
    }

    /// Folder for the next chat, from the new-chat screen: no chat is created.
    pub(super) fn pick_folder_for_new_chat(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.projects.picked = None;
                this.use_folder_for_new_chat(path.to_string_lossy().into_owned(), cx)
            });
        })
        .detach();
    }

    /// "No project": each chat starts in its own ephemeral scratch directory
    /// owned by the engine (`{data_dir}/scratch/{chat_id}`).
    pub(super) fn use_no_project_for_new_chat(&mut self, cx: &mut Context<Self>) {
        self.state.new_chat_no_project = true;
        self.state.new_chat_space = None;
        self.projects.picked = None;
        self.state.clear_branches_for_no_project();
        self.create_error = None;
        cx.notify();
    }

    /// Make `path` (a space, created or reused) the next chat's folder.
    fn use_folder_for_new_chat(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            self.report("no engine", "not connected");
            return;
        };
        let home = self.projects.home.clone();
        let picked = self.projects.picked.clone();
        cx.spawn(async move |this, cx| {
            let res = client
                .call("create_space", serde_json::json!({ "path": path }))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.projects.home != home || this.projects.picked != picked {
                    return;
                }
                // The main folder can change while create_space is in flight.
                if home == picked
                    && let Some(id) = home.as_deref()
                    && !this
                        .projects
                        .store
                        .project(id)
                        .and_then(|project| project.primary())
                        .is_some_and(|folder| folder.path == path)
                {
                    return;
                }
                match res
                    .as_ref()
                    .ok()
                    .and_then(|v| v.get("space_id"))
                    .and_then(|s| s.as_str())
                {
                    Some(space_id) => {
                        this.state.record_created_space(space_id, &path);
                        this.state.new_chat_no_project = false;
                        this.state.new_chat_space = Some(space_id.to_string());
                        this.state.reset_branch_for_folder();
                        this.create_error = None;
                    }
                    None => {
                        if home.is_some() {
                            this.create_error = Some("Couldn’t open the starting folder. Check its path and try again.".into());
                        }
                        this.report(
                            "create_space failed",
                            res.err().unwrap_or_else(|| "no space_id".into()),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// First send with no folder yet: starts an isolated per-chat scratch
    /// workspace directly on the engine.
    fn create_no_project_chat(
        &mut self,
        first_message: String,
        target_bot: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.start_create_chat_rpc(None, Some(first_message), target_bot, cx);
    }

    fn create_chat_in(
        &mut self,
        space_id: String,
        cwd: String,
        first_message: Option<String>,
        target_bot: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.start_create_chat_rpc(Some((space_id, cwd)), first_message, target_bot, cx);
    }

    fn start_create_chat_rpc(
        &mut self,
        target: Option<(String, String)>,
        first_message: Option<String>,
        target_bot: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let harness = self.selected_harness.clone();
        let (model, effort) = if self.selected_harness_is_external() && self.selected_model.is_empty() {
            ("agent-default".to_owned(), String::new())
        } else {
            (self.selected_model.clone(), self.selected_effort.clone())
        };
        let permission = self.effective_permission().as_str();
        let plan_mode = self.plan_on_value();
        // The branch this chat starts on, before the registry mirror lands.
        let branch = self.state.selected_branch.clone();
        let owner = self.draft_owner();
        let source_project = self.draft_project.clone();
        let first_images = if first_message.is_some() {std::mem::take(&mut self.pending_images)} else {Vec::new()};
        self.creating_chat = first_message.is_some();
        self.create_error = None;
        let scratch = target.is_none();
        let (fallback_space, fallback_cwd, link, params) = match target {
            Some((space_id, cwd)) => {
                // Link the chat to its project before the first message can start a run.
                let link = self.projects.link_plan(&cwd);
                let params = serde_json::json!({
                    "space_id": space_id,
                    "cwd": cwd,
                    "title": "New Chat",
                    "harness": harness,
                    "model": model,
                    "reasoning": effort,
                    "permission": permission,
                    "plan_mode": plan_mode,
                    "branch": branch,
                });
                (space_id, cwd, link, params)
            }
            None => {
                let params = serde_json::json!({
                    "title": "New Chat",
                    "harness": harness,
                    "model": model,
                    "reasoning": effort,
                    "permission": permission,
                    "plan_mode": plan_mode,
                    "scratch": true,
                });
                (String::new(), String::new(), None, params)
            }
        };
        cx.spawn(async move |this, cx| {
            let res = client.call("create_chat", params).await;
            let _ = this.update(cx, |this, cx| {
                this.creating_chat = false;
                let parsed = res.and_then(|v| {
                    let chat_id = v
                        .get("chat_id")
                        .and_then(|s| s.as_str())
                        .map(String::from)
                        .ok_or_else(|| "create_chat returned no chat_id".to_string())?;
                    let space_id = v
                        .get("space_id")
                        .and_then(|s| s.as_str())
                        .map(String::from)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| fallback_space.clone());
                    let cwd = v
                        .get("cwd")
                        .and_then(|s| s.as_str())
                        .map(String::from)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| fallback_cwd.clone());
                    Ok((chat_id, space_id, cwd))
                });
                match parsed {
                    Ok((chat_id, space_id, cwd)) => {
                        let now = AppState::now_ms();
                        if scratch && !space_id.is_empty() {
                            this.state.record_created_scratch_space(&space_id);
                        }
                        let chat = this.state.chats.entry(chat_id.clone()).or_insert_with(|| {
                            ChatItem::test(
                                &chat_id,
                                &space_id,
                                "New Chat",
                                ChatStatus::Idle,
                                now,
                                now,
                            )
                        });
                        chat.space_id = space_id;
                        chat.cwd = cwd;
                        // Before the registry mirror lands, the tab and the
                        // sidebar row already name the branch it started on.
                        if !scratch {
                            chat.branch = branch.clone().unwrap_or_default();
                        }
                        chat.harness = harness;
                        chat.model = model;
                        chat.reasoning = effort;
                        chat.reasoning_known = true;
                        chat.permission = permission.to_string();
                        chat.plan_mode = plan_mode;
                        if let Some((project, scope)) = link {
                            this.projects.record_chat(&chat_id, &project, scope);
                        }
                        if this.projects.home.is_some() {
                            this.leave_project_home();
                        } else {
                            this.projects.picked = None;
                        }
                        if let Some(text) = first_message {
                            this.pending_first_message = Some((chat_id.clone(), text, target_bot, first_images));
                        }
                        this.state.open_or_focus_tab(&chat_id);
                    }
                    Err(err) => {
                        // Shown at the composer (e.g. a dirty tree refusing a
                        // branch switch); the message goes back in the input.
                        tracing::warn!("create_chat failed: {err}");
                        this.restore_images(owner, first_images);
                        if this.draft_project == source_project {
                            this.create_error = Some(err);
                            this.restore_draft = first_message;
                        } else if let Some(text) = first_message {
                            this.report("Couldn’t start chat", err);
                            let prompt = gpui_base::input::InputContent::new(text);
                            if let Some(id) = source_project {
                                this.project_prompts.entry(id).or_insert(prompt);
                            } else {
                                this.sidebar_history.new_chat_draft.get_or_insert(prompt);
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn archive_chat(&mut self, chat_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            if let Some(chat) = self.state.chats.get_mut(&chat_id) {
                chat.archived = true;
            }
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client.set_archived(&chat_id, true).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        if let Some(chat) = this.state.chats.get_mut(&chat_id) {
                            chat.archived = true;
                        }
                    }
                    Err(err) => this.report("archive failed", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The pointer entered or left the toggle or the floating sidebar. Entering
    /// shows it; leaving closes it after a beat, so crossing the gap between
    /// the button and the panel doesn't flicker it shut.
    pub(super) fn peek_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if !self.state.ui_settings.sidebar_collapsed {
            return;
        }
        if hovered {
            self.peek_close = None;
            if !self.sidebar_peek {
                // Also catches it mid-exit: it slides back in.
                self.peek_motion = sidebar::retarget_fold(self.peek_motion, true, self.reduced());
                self.sidebar_peek = true;
                self.peek_closing = false;
                self.peek_gen += 1;
                cx.notify();
            }
            return;
        }
        self.peek_close = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.peek_close = None;
                // A menu or prompt opened from the panel keeps it up.
                let busy = this.sidebar_chat_menu.is_some()
                    || this.state.space_menu.is_some()
                    || this.state.show_overflow_menu
                    || this.confirming_delete_chats.is_some()
                    || this.delete_confirm_leaving.is_some()
                    || this.state.confirming_delete_space.is_some()
                    || this.state.renaming_space.is_some();
                if busy || !this.sidebar_peek {
                    return;
                }
                // Keep the pointer grace period above, but cut the visual exit
                // without retaining an outgoing surface under Reduce Motion.
                this.sidebar_peek = false;
                this.peek_motion = sidebar::retarget_fold(this.peek_motion, false, this.reduced());
                this.peek_closing = !this.reduced();
                this.peek_gen += 1;
                cx.notify();
                if !this.peek_closing {
                    return;
                }
                let generation = this.peek_gen;
                this.peek_close = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(crate::motion::FAST + Duration::from_millis(30))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this.peek_gen == generation {
                            this.peek_closing = false;
                            cx.notify();
                        }
                    });
                }));
            });
        }));
    }

    /// Delete chats everywhere. Deleting the open chat lands on the new-chat
    /// screen rather than whichever chat happens to be next.
    pub fn delete_chats(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        self.confirming_delete_chats = None;
        self.delete_confirm_leaving = None;
        // Play the row leave first, then hit the engine.
        self.rows_exit_gen += 1;
        self.rows_exiting = ids.clone();
        let Some(client) = self.client.clone() else {
            self.report("delete failed", "not connected");
            self.rows_exiting.clear();
            return;
        };
        let exit_gen = self.rows_exit_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::motion::BASE).await;
            let res = client.delete_chats(&ids).await;
            let _ = this.update(cx, |this, cx| {
                if this.rows_exit_gen == exit_gen {
                    this.rows_exiting.clear();
                }
                match res {
                    Ok(()) => {
                        let active_deleted = this
                            .state
                            .active_tab
                            .as_ref()
                            .is_some_and(|a| ids.contains(a));
                        for id in &ids {
                            if let Some(chat) = this.state.chats.get_mut(id) {
                                chat.tombstoned = true;
                            }
                            this.state.close_tab(id);
                        }
                        if active_deleted {
                            this.state.active_tab = None;
                        }
                        this.selected_chats.retain(|id| !ids.contains(id));
                        if this.selected_chats.is_empty() {
                            this.select_anchor = None;
                            this.select_leaving = None;
                        }
                    }
                    Err(err) => this.report("delete failed", err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Enter select mode (first pick) or clear it with an exit fade.
    pub(super) fn note_selection_changed(&mut self, had: usize, _cx: &mut Context<Self>) {
        let now = self.selected_chats.len();
        if had == 0 && now > 0 {
            self.select_mode_gen += 1;
            self.select_leaving = None;
        } else if had > 0 && now == 0 && self.select_leaving.is_none() {
            // Cleared instantly (e.g. after delete emptied the set): nothing to fade.
        }
    }

    /// Open the centered delete confirmation for these chat ids.
    pub(super) fn ask_delete_chats(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        self.delete_confirm_gen += 1;
        self.delete_confirm_leaving = None;
        self.confirming_delete_chats = Some(ids);
        cx.notify();
    }

    /// Open the delete-folder confirmation for this folder (space) id.
    pub(super) fn ask_delete_space(&mut self, id: String, cx: &mut Context<Self>) {
        self.delete_space_gen += 1;
        self.delete_space_leaving = None;
        self.state.confirming_delete_space = Some(id);
        cx.notify();
    }

    /// Fade the delete-folder modal out (Cancel, backdrop), like the chats one.
    pub(super) fn dismiss_delete_space(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.state.confirming_delete_space.take() else {
            return;
        };
        if self.reduced() {
            cx.notify();
            return;
        }
        self.delete_space_gen += 1;
        let n = self.delete_space_gen;
        self.delete_space_leaving = Some((n, id));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::FAST + std::time::Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .delete_space_leaving
                    .as_ref()
                    .is_some_and(|(m, _)| *m == n)
                {
                    this.delete_space_leaving = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Fade the delete modal out (Cancel, Escape, backdrop). Keeps the card
    /// on screen for one FAST beat so the exit plays.
    pub(super) fn dismiss_delete_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(ids) = self.confirming_delete_chats.take() else {
            return;
        };
        self.delete_confirm_gen += 1;
        let n = self.delete_confirm_gen;
        self.delete_confirm_leaving = Some((n, ids));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::FAST + std::time::Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .delete_confirm_leaving
                    .as_ref()
                    .is_some_and(|(m, _)| *m == n)
                {
                    this.delete_confirm_leaving = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn enter_select_mode(&mut self, cx: &mut Context<Self>) {
        if self.select_mode {
            return;
        }
        self.summary_hover.clear();
        self.select_mode = true;
        self.select_mode_gen += 1;
        self.select_leaving = None;
        cx.notify();
    }

    pub(super) fn exit_select_mode(&mut self, cx: &mut Context<Self>) {
        self.select_mode = false;
        self.fade_out_selection(cx);
    }

    pub(super) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.select_mode = false;
        if self.selected_chats.is_empty() {
            return;
        }
        self.fade_out_selection(cx);
    }

    fn fade_out_selection(&mut self, cx: &mut Context<Self>) {
        self.select_leaving = Some(self.select_mode_gen);
        let n = self.select_mode_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::FAST + std::time::Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.select_leaving == Some(n) {
                    this.selected_chats.clear();
                    this.select_anchor = None;
                    this.select_leaving = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn enter_project_select_mode(&mut self, cx: &mut Context<Self>) {
        if self.project_select_mode {
            return;
        }
        self.project_select_mode = true;
        self.project_select_mode_gen += 1;
        self.project_select_leaving = None;
        cx.notify();
    }

    pub(super) fn exit_project_select_mode(&mut self, cx: &mut Context<Self>) {
        self.project_select_mode = false;
        self.selected_projects.clear();
        self.project_select_leaving = Some(self.project_select_mode_gen);
        let n = self.project_select_mode_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::FAST + std::time::Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.project_select_leaving == Some(n) {
                    this.project_select_leaving = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn toggle_project_selection(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self.selected_projects.iter().position(|p| p == id) {
            self.selected_projects.remove(pos);
        } else {
            self.selected_projects.push(id.to_string());
        }
        cx.notify();
    }

    pub(super) fn ask_delete_projects(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if !ids.is_empty() {
            self.ask_project_removal(projects::ProjectRemoval::Projects(ids), cx);
        }
    }

    fn ask_project_removal(&mut self, target: projects::ProjectRemoval, cx: &mut Context<Self>) {
        self.delete_projects_confirm_gen = self.delete_projects_confirm_gen.wrapping_add(1);
        self.confirming_delete_projects = Some(target);
        self.delete_projects_confirm_leaving = None;
        cx.notify();
    }

    pub(super) fn dismiss_delete_projects_confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.confirming_delete_projects.take() {
            let confirm_gen = self.delete_projects_confirm_gen;
            self.delete_projects_confirm_leaving = Some((confirm_gen, target));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::FAST + std::time::Duration::from_millis(20))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this
                        .delete_projects_confirm_leaving
                        .as_ref()
                        .map(|(n, _)| *n)
                        == Some(confirm_gen)
                    {
                        this.delete_projects_confirm_leaving = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        }
    }

    pub(super) fn delete_projects(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        self.dismiss_delete_projects_confirm(cx);
        if self.projects.home.as_ref().is_some_and(|id| ids.contains(id)) {
            self.leave_project_home();
        }
        self.projects
            .store
            .projects
            .retain(|p| !ids.contains(&p.id));
        self.projects.save();
        self.exit_project_select_mode(cx);
        cx.notify();
    }

    pub fn delete_space(&mut self, space_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            self.state.on_space_deleted(&space_id);
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client.delete_space(&space_id).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(()) => this.state.on_space_deleted(&space_id),
                    Err(err) => this.report("delete space failed", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_rename(&mut self, space_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .state
            .spaces
            .get(&space_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        self.rename_input.update(cx, |s, cx| {
            s.set_value(name.clone(), window, cx);
            s.focus(window, cx);
        });
        self.state.renaming_space = Some((space_id, name));
        self.state.space_menu = None;
        cx.notify();
    }

    fn save_rename(&mut self, cx: &mut Context<Self>) {
        let Some((space_id, _)) = self.state.renaming_space.clone() else {
            return;
        };
        let name = self.rename_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        self.rename_space(space_id, name, cx);
    }

    pub fn rename_space(&mut self, space_id: String, new_name: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            if let Some(space) = self.state.spaces.get_mut(&space_id) {
                space.name = new_name;
            }
            self.state.renaming_space = None;
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client.rename_space(&space_id, &new_name).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        if let Some(space) = this.state.spaces.get_mut(&space_id) {
                            space.name = new_name;
                        }
                        this.state.renaming_space = None;
                    }
                    Err(err) => this.report("rename failed", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn active_chat_title(&self) -> Option<(String, String, bool)> {
        let chat_id = self.current_chat.as_ref()?;
        let raw = self
            .state
            .chats
            .get(chat_id)
            .map(|c| c.title.trim())
            .filter(|title| !title.is_empty() && *title != "New chat");
        let is_placeholder = raw.is_none();
        let display = raw.unwrap_or("New chat").to_string();
        Some((chat_id.clone(), display, is_placeholder))
    }

    pub(super) fn start_chat_title_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((chat_id, display, is_placeholder)) = self.active_chat_title() else {
            return;
        };
        let prefill = if is_placeholder {
            String::new()
        } else {
            display
        };
        self.renaming_chat = Some(chat_id);
        self.chat_title_input.update(cx, |s, cx| {
            s.set_value(prefill, window, cx);
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        cx.notify();
    }

    pub(super) fn cancel_chat_title_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.renaming_chat.take().is_none() {
            return false;
        }
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
        true
    }

    pub(super) fn save_chat_title_rename(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(chat_id) = self.renaming_chat.take() else {
            return;
        };
        let new_title = self.chat_title_input.read(cx).value().trim().to_string();
        if let Some(window) = window {
            self.composer.update(cx, |s, cx| s.focus(window, cx));
        }
        let prev = self
            .state
            .chats
            .get(&chat_id)
            .map(|c| c.title.clone())
            .unwrap_or_default();
        if new_title.is_empty() || new_title == prev.trim() {
            cx.notify();
            return;
        }
        if let Some(chat) = self.state.chats.get_mut(&chat_id) {
            chat.title = new_title.clone();
        }
        let Some(client) = self.client.clone() else {
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client.rename_chat(&chat_id, &new_title).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = res {
                    if let Some(chat) = this.state.chats.get_mut(&chat_id) {
                        chat.title = prev;
                    }
                    this.report("rename failed", err);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── Pickers ─────────────────────────────────────────────────────────

    fn load_harnesses(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client.list_harnesses().await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(rows) => {
                        this.harnesses = HarnessOption::parse_list(&rows);
                        if let Some(harness) = this.current_chat.as_ref()
                            .and_then(|chat_id| this.state.chats.get(chat_id))
                            .map(|chat| &chat.harness).filter(|id| !id.is_empty())
                        {
                            // Refreshing detection must never move an existing chat to another agent.
                            this.selected_harness.clone_from(harness);
                        } else if this.current_chat.is_none() {
                            let selectable = this.harnesses.iter()
                                .any(|h| h.installed && h.id == this.selected_harness);
                            if !selectable && !this.selected_harness_is_external()
                                && let Some(id) = HarnessOption::default_id(&this.harnesses)
                            {
                                this.selected_harness = id;
                            }
                            if !this.selected_harness_is_external() {
                                this.apply_harness_prefs();
                            }
                        }
                        let harness = this.selected_harness.clone();
                        if !harness.is_empty() {
                            this.ensure_models(harness, cx);
                        }
                    }
                    Err(err) => this.report("list_harnesses failed", err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_models(&mut self, harness: String, cx: &mut Context<Self>) {
        if crate::composer::external_agent_setup(&harness).is_some()
            || self.harnesses.iter().any(|h| h.id == harness && !h.supports_model_selection)
        {
            return;
        }
        if self.models.contains_key(&harness) || !self.models_loading.insert(harness.clone()) {
            return;
        }
        self.models_error.remove(&harness);
        let Some(client) = self.client.clone() else {
            return;
        };
        // The skeleton shimmers on the shared ticker while this loads.
        self.kick_motion(cx);
        cx.spawn(async move |this, cx| {
            let res = client
                .call("list_models", serde_json::json!({ "harness": harness }))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.models_loading.remove(&harness);
                match res {
                    Ok(v) => {
                        this.models_ready_at
                            .insert(harness.clone(), std::time::Instant::now());
                        this.kick_motion(cx);
                        let list = ModelList::parse(&v);
                        if harness == this.selected_harness
                            && (this.selected_model.is_empty()
                                || list.get(&this.selected_model).is_none())
                        {
                            this.selected_model = list.initial_model();
                        }
                        if harness == this.selected_harness {
                            this.selected_effort =
                                list.coerce_effort(&this.selected_model, &this.selected_effort);
                        }
                        let current = harness == this.selected_harness;
                        this.models.insert(harness, list);
                        if current {
                            this.remember_harness_prefs();
                        }
                    }
                    Err(err) => {
                        this.models_error.insert(harness, err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_harness(&mut self, id: String, cx: &mut Context<Self>) {
        // A chat keeps the harness it started with, and absent agents cannot be selected.
        if self.current_chat.is_some()
            || !self.harnesses.iter().any(|h| h.id == id && h.installed)
        {
            return;
        }
        let before = self.model_chip_parts();
        let permission = self.effective_permission();
        self.selected_model = self
            .models
            .get(&id)
            .map(|m| m.initial_model())
            .unwrap_or_default();
        self.selected_effort.clear();
        self.selected_permission = keel_proto::PermissionMode::Ask;
        self.selected_harness = id.clone();
        self.apply_harness_prefs();
        if self.effective_permission() != permission {
            self.permission_prev = permission;
            self.permission_roll += 1;
        }
        if self.open_picker() == Some(composer_view::Picker::Folder) {
            self.set_picker(None, cx);
        }
        self.start_model_roll(before, true);
        self.ensure_models(id, cx);
        cx.notify();
    }

    fn select_model(&mut self, model: String, effort: Option<String>, cx: &mut Context<Self>) {
        if !self.selected_harness_supports_models() { return; }
        let before = self.model_chip_parts();
        let before_effort = self.selected_effort.clone();
        let before_has_effort = self.model_has_effort(&self.selected_model);
        let up = self
            .models
            .get(&self.selected_harness)
            .map(|l| {
                let at = |id: &str| l.models.iter().position(|m| m.id == id);
                at(&model) >= at(&self.selected_model)
            })
            .unwrap_or(true);
        let next_effort = self
            .models
            .get(&self.selected_harness)
            .map(|l| l.coerce_effort(&model, effort.as_deref().unwrap_or(&self.selected_effort)))
            .unwrap_or_default();
        let effort_up = self
            .models
            .get(&self.selected_harness)
            .map(|l| {
                let levels = l.levels(&model);
                let rank = |raw: &str| {
                    if raw.is_empty() {
                        0
                    } else {
                        levels.iter().position(|lv| lv == raw).map_or(0, |i| i + 1)
                    }
                };
                rank(&next_effort) >= rank(&before_effort)
            })
            .unwrap_or(true);
        self.selected_effort = next_effort;
        self.selected_model = model;
        self.start_model_roll(before, up);
        if before_has_effort && self.model_has_effort(&self.selected_model) {
            let old_label = composer_view::effort_label(&before_effort);
            let new_label = composer_view::effort_label(&self.selected_effort);
            if old_label != new_label {
                self.effort_prev = old_label;
                self.effort_roll += 1;
                self.effort_roll_up = effort_up;
            }
        } else {
            self.effort_roll = 0;
        }
        self.remember_harness_prefs();
        self.push_chat_options(cx);
        cx.notify();
    }

    /// Model + effort apply to the active chat's next turn (when it runs the
    /// selected harness), and to new sessions.
    fn push_chat_options(&mut self, cx: &mut Context<Self>) {
        let external = self.selected_harness_is_external();
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        let Some(chat) = self.state.chats.get_mut(&chat_id) else {
            return;
        };
        if !chat.harness.is_empty() && chat.harness != self.selected_harness {
            return; // harness cannot change on an existing chat
        }
        chat.model = self.selected_model.clone();
        chat.reasoning = self.selected_effort.clone();
        chat.reasoning_known = true;
        let permission = self.effective_permission().as_str();
        let plan_mode = self
            .state
            .chats
            .get(&chat_id)
            .map(|chat| chat.plan_mode)
            .unwrap_or(self.plan_mode_draft);
        if let Some(chat) = self.state.chats.get_mut(&chat_id) {
            chat.permission = permission.to_string();
            chat.plan_mode = plan_mode;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let params = if external {
            serde_json::json!({"chat_id": chat_id, "permission": permission})
        } else {
            serde_json::json!({
                "chat_id": chat_id,
                "model": self.selected_model,
                "reasoning": self.selected_effort,
                "permission": permission,
                "plan_mode": plan_mode,
            })
        };
        cx.spawn(async move |this, cx| {
            if let Err(err) = client.call("set_chat_options", params).await {
                let _ = this.update(cx, |this, cx| {
                    this.report("set_chat_options failed", err);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Rolls the model chip's label from `before` to the current label, if
    /// it changed.
    fn start_model_roll(&mut self, before: (Option<String>, String), up: bool) {
        if before != self.model_chip_parts() {
            self.model_prev_provider = before.0;
            self.model_prev = before.1;
            self.model_roll += 1;
            self.model_roll_up = up;
        }
    }

    /// `(provider, display_name)` for `harness` and `model`, matching the
    /// composer model chip (`None` provider when unknown or `model` is empty).
    fn model_display_parts(&self, harness: &str, model: &str) -> (Option<String>, String) {
        if model.is_empty() {
            return (None, "default".into());
        }
        let name = self
            .model_name(harness, model)
            .unwrap_or_else(|| crate::model_menu::format_name(model));
        let provider = self.model_provider(harness, model, &name);
        (provider, name)
    }

    /// The group label for `model`: the harness's own for a listed one (a
    /// custom endpoint by its name), else read from the id.
    fn model_provider(&self, harness: &str, model: &str, name: &str) -> Option<String> {
        match self.models.get(harness).and_then(|l| l.get(model)) {
            Some(listed) => crate::model_menu::display_provider_of(listed),
            None => crate::model_menu::display_provider(model, name),
        }
    }

    fn model_chip_parts(&self) -> (Option<String>, String) {
        self.model_display_parts(&self.selected_harness, &self.selected_model)
    }

    /// The model a tagged bot will run with: its DM chat's saved pick, else
    /// the current chat's pick. Shown in the `@` menu so the choice is clear.
    fn bot_model_label(&self, bot: &keel_proto::bots::Bot) -> Option<String> {
        let chat = bot
            .chat_id
            .as_deref()
            .and_then(|chat_id| self.state.chats.get(chat_id));
        let (harness, model) = match chat {
            Some(chat) if !chat.model.is_empty() => (chat.harness.as_str(), chat.model.as_str()),
            _ => (self.selected_harness.as_str(), self.selected_model.as_str()),
        };
        if model.is_empty() {
            return None;
        }
        Some(
            self.model_name(harness, model)
                .unwrap_or_else(|| crate::model_menu::format_name(model)),
        )
    }

    /// A model's display name, when its harness list or the saved pick knows it.
    fn model_name(&self, harness: &str, model: &str) -> Option<String> {
        match self.models.get(harness) {
            Some(l) => l.get(model).map(|m| m.name.clone()),
            // List still loading: the name saved with the pick, not the raw id.
            None => self
                .state
                .ui_settings
                .harness_prefs
                .get(harness)
                .filter(|p| p.model == model && !p.model_name.is_empty())
                .map(|p| crate::model_menu::format_name(&p.model_name)),
        }
    }

    fn model_label(&self) -> String {
        match self.model_name(&self.selected_harness, &self.selected_model) {
            Some(n) => n,
            None if self.selected_model.is_empty() => "default".into(),
            None => crate::model_menu::format_name(&self.selected_model),
        }
    }

    fn harness_label(&self) -> String {
        self.harnesses
            .iter()
            .find(|h| h.id == self.selected_harness)
            .map(|h| h.display_name.clone())
            .unwrap_or_else(|| {
                if self.selected_harness.is_empty() {
                    "…".into()
                } else {
                    crate::composer::external_agent_setup(&self.selected_harness)
                        .map_or_else(|| self.selected_harness.clone(), |(name, _)| name.to_owned())
                }
            })
    }

    fn model_has_effort(&self, model: &str) -> bool {
        self.selected_harness_supports_models() && self.models
            .get(&self.selected_harness)
            .is_some_and(|list| !list.levels(model).is_empty())
    }
}

// ── Shared widgets ──────────────────────────────────────────────────────

use crate::icons::Icon;
use crate::style::KeelStyled;
use gpui::{Anchor, AnyElement, ElementId, div, prelude::*};

/// One row of a menu or picker: full-width, hover overlay, optional check.
fn menu_item(
    id: impl Into<gpui::SharedString>,
    t: Tokens,
    enabled: bool,
    checked: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Name(id.into()))
        .relative()
        .flex_none()
        .min_h(zpx(MENU_ROW_H))
        .px_2()
        .py_1()
        .when(checked, |d| d.pr(zpx(28.)))
        .rounded(crate::style::r_md())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .t_small()
        .text_color(c(if enabled { t.text } else { t.text_faint }))
        .when(enabled, |s| {
            s.cursor_pointer()
                .hover(|s| s.text_color(c(t.text)))
                .hover_fade(c(t.hover), Some(c(t.selected)))
        })
        // The check sits at the row's right end, so every label starts on
        // the same inset as the section labels above it.
        .when(checked, |d| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(zpx(8.))
                    .flex()
                    .items_center()
                    .text_color(c(t.accent))
                    .child(Icon::Check.el(zpx(14.))),
            )
        })
}

/// Height of one menu row.
const MENU_ROW_H: f32 = 28.;

/// A menu action: a plain 14 px icon, then whatever the caller adds (the
/// label, a [`menu_hint`]), on [`menu_item`]'s geometry. `danger` tints
/// icon, label and hover red.
fn menu_action(
    id: impl Into<gpui::SharedString>,
    icon: impl IntoElement,
    danger: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    let (hover, press) = if danger {
        // Tint only the surface; dimming the whole row also dims danger ink.
        // The light floating surface has the tighter contrast budget.
        (c(t.danger).opacity(0.02), c(t.danger).opacity(0.045))
    } else {
        (c(t.hover), c(t.selected))
    };
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .h(zpx(MENU_ROW_H))
        .px_2()
        .rounded(crate::style::r_md())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .t_small()
        .text_color(c(if danger { t.danger } else { t.text }))
        .hover_fade(hover, Some(press))
        .child(
            div()
                .w(zpx(14.))
                .flex_none()
                .flex()
                .justify_center()
                .text_color(c(if danger { t.danger } else { t.text_muted }))
                .child(icon),
        )
}

/// A faint trailing hint on a menu row, such as a modifier shortcut.
fn menu_hint(text: impl Into<gpui::SharedString>, t: Tokens) -> gpui::Div {
    div()
        .ml_auto()
        .pl_3()
        .flex_none()
        .t_caption()
        .text_color(c(t.text_faint))
        .child(text.into())
}

/// A menu's empty-section placeholder: a muted icon and text on a
/// [`menu_action`]'s geometry (the icon in its icon column). Static: no id, hover or click, so keyboard and
/// pointer pass it by.
fn menu_empty_row(icon: Icon, text: impl Into<gpui::SharedString>, t: Tokens) -> gpui::Div {
    div()
        .flex_none()
        .h(zpx(MENU_ROW_H))
        .px_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .t_small()
        .text_color(c(t.text_faint))
        .child(
            div()
                .w(zpx(14.))
                .flex_none()
                .flex()
                .justify_center()
                .child(icon.el(zpx(14.))),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(text.into()),
        )
}

/// Section label inside a menu.
fn menu_label(text: impl Into<gpui::SharedString>, t: Tokens) -> gpui::Div {
    div()
        .flex_none()
        .px_2()
        .pt_1()
        .pb_0p5()
        .t_caption()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_faint))
        .child(text.into())
}

fn menu_separator(t: Tokens) -> gpui::Div {
    div().flex_none().my_1().h(zpx(1.)).bg(c(t.border))
}

/// A floating menu anchored below its trigger. Clicking outside closes it;
/// `leaving` (from [`KeelWindow::menu_phase`]) plays its exit.
#[allow(dead_code)]
fn floating_menu(
    id: &'static str,
    t: Tokens,
    width: f32,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    floating_menu_at(id, t, width, false, leaving, reduced, on_dismiss, items)
}

fn sidebar_menu(
    id: &'static str,
    t: Tokens,
    width: f32,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    sidebar_menu_at(id, t, width, 32., 0., leaving, reduced, on_dismiss, items)
}

fn sidebar_menu_at(
    id: &'static str,
    t: Tokens,
    width: f32,
    offset_left: f32,
    offset_top: f32,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    let panel = menu_panel_with_max_h(id, t, width, 360., false, items)
        .when(leaving.is_none(), |d| d.on_mouse_down_out(on_dismiss));
    gpui::deferred(
        div()
            .absolute()
            .top(zpx(offset_top))
            .left(zpx(offset_left))
            .child(menu_motion(panel, id, false, leaving, reduced)),
    )
    .with_priority(1)
    .into_any_element()
}

/// Like [`floating_menu`]; `up` opens it above the trigger (composer pickers).
#[allow(clippy::too_many_arguments)]
fn floating_menu_at(
    id: &'static str,
    t: Tokens,
    width: f32,
    up: bool,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    let anchor = if up {
        Anchor::BottomLeft
    } else {
        Anchor::TopLeft
    };
    floating_menu_positioned(
        id, t, width, anchor, None, up, leaving, reduced, on_dismiss, items,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn floating_menu_positioned(
    id: &'static str,
    t: Tokens,
    width: f32,
    anchor: Anchor,
    at: Option<gpui::Point<gpui::Pixels>>,
    up: bool,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    floating_menu_positioned_with_max_h(
        id, t, width, 360., anchor, at, up, leaving, reduced, on_dismiss, items,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn floating_menu_positioned_with_max_h(
    id: &'static str,
    t: Tokens,
    width: f32,
    max_h: f32,
    anchor: Anchor,
    at: Option<gpui::Point<gpui::Pixels>>,
    up: bool,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    floating_menu_positioned_with_max_h_in_layer(
        id, t, width, max_h, anchor, at, up, leaving, reduced, on_dismiss, items, 1,
    )
}

/// Place a menu owned by a modal in its parent's tier. Deferred painting
/// sorts globally: a regular tier-1 menu would paint under its own scrim.
#[allow(clippy::too_many_arguments)]
pub(super) fn floating_menu_positioned_with_max_h_in_layer(
    id: &'static str,
    t: Tokens,
    width: f32,
    max_h: f32,
    anchor: Anchor,
    at: Option<gpui::Point<gpui::Pixels>>,
    up: bool,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
    layer: usize,
) -> AnyElement {
    let panel = menu_panel_with_max_h(id, t, width, max_h, up, items)
        .when(leaving.is_none(), |d| d.on_mouse_down_out(on_dismiss));
    anchored_menu_positioned_in_layer(
        anchor,
        at,
        menu_motion(panel, id, up, leaving, reduced),
        layer,
    )
}

/// Ordinary anchored menu motion. The caller owns the anchor and any exit retention.
pub(super) fn menu_motion<E: IntoElement + Styled + 'static>(
    el: E,
    id: &str,
    up: bool,
    leaving: Option<u64>,
    reduced: bool,
) -> AnyElement {
    crate::motion::popover(el, id, up, leaving, reduced)
}

/// The floating surface shared by menus: fixed width, scrolls past 360 px.
fn menu_panel(
    id: &'static str,
    t: Tokens,
    width: f32,
    up: bool,
    items: Vec<AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    menu_panel_with_max_h(id, t, width, 360., up, items)
}

/// A menu panel with a configurable max height.
fn menu_panel_with_max_h(
    id: &'static str,
    t: Tokens,
    width: f32,
    max_h: f32,
    up: bool,
    items: Vec<AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    menu_panel_surface(id, t, items)
        .when(up, |d| d.mb_1())
        .when(!up, |d| d.mt_1())
        .w(zpx(width))
        .max_h(zpx(max_h))
}

/// Ordinary floating menu chrome; the host supplies size and external gap.
fn menu_panel_surface(
    id: &'static str,
    t: Tokens,
    items: Vec<AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .occlude()
        .overflow_y_scroll()
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .p_1()
        .flex()
        .flex_col()
        .floating_surface(t)
        .bg(c(t.floating))
        .border_1()
        .border_color(c(t.border))
        .rounded(crate::style::r_lg())
        .shadow(crate::style::elevation_floating(t))
        .children(items)
}

fn anchored_menu_positioned(
    anchor: Anchor,
    at: Option<gpui::Point<gpui::Pixels>>,
    menu: AnyElement,
) -> AnyElement {
    anchored_menu_positioned_in_layer(anchor, at, menu, 1)
}

/// Beside its trigger at the specified overlay tier, kept inside the window.
fn anchored_menu_positioned_in_layer(
    anchor: Anchor,
    at: Option<gpui::Point<gpui::Pixels>>,
    menu: AnyElement,
    layer: usize,
) -> AnyElement {
    let mut a = gpui::anchored()
        .anchor(anchor)
        .snap_to_window_with_margin(zpx(8.));
    if let Some(pos) = at {
        a = a.position(pos);
    }
    gpui::deferred(a.child(menu))
        .with_priority(layer)
        .into_any_element()
}

/// Small square button for header controls.
fn icon_button(id: &'static str, icon: Icon, t: Tokens) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(zpx(26.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::style::r_md())
        .text_color(c(t.text))
        .cursor_pointer()
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(icon.el(zpx(15.)))
}

/// Empty title-bar space: drags the window, double-click zooms it.
fn drag_region(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).flex_1().h_full().on_mouse_down(
        gpui::MouseButton::Left,
        |event: &gpui::MouseDownEvent, window, _| {
            if event.click_count >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        },
    )
}

fn status_color(status: keel_proto::DisplayStatus, t: Tokens) -> Option<u32> {
    use keel_proto::DisplayStatus;
    Some(match status {
        DisplayStatus::Running => t.accent,
        DisplayStatus::AwaitingInput => t.warning,
        DisplayStatus::Aborted => t.danger,
        DisplayStatus::Unknown => t.text_faint,
        DisplayStatus::Idle => return None,
    })
}

fn status_dot(
    status: keel_proto::DisplayStatus,
    id: &str,
    t: Tokens,
    reduced: bool,
) -> Option<AnyElement> {
    use keel_proto::DisplayStatus;
    let color = status_color(status, t)?;
    Some(match status {
        DisplayStatus::Running => div()
            .flex_none()
            .child(crate::motion::dot_grid_at(
                c(color),
                format!("status-{id}"),
                2.,
                1.,
                reduced,
            ))
            .into_any_element(),
        _ => div()
            .size(zpx(7.))
            .flex_none()
            .rounded_full()
            .bg(c(color))
            .into_any_element(),
    })
}

/// Image by extension; the host checks the bytes again before storing.
fn is_image_path(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp"
        )
    })
}

/// The `@` reference being typed in the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mention {
    pub at: usize,
    pub query: String,
    pub active: usize,
    /// A `/` command at the start of the message, rather than an `@` reference.
    pub slash: bool,
}

/// A slash command or skill the chat's harness picks up from disk.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SlashCommand {
    pub name: String,
    /// What invokes it, put at the start of the message: `/review`.
    pub insert: String,
    pub description: String,
    pub skill: bool,
    pub project: bool,
}

impl SlashCommand {
    fn parse(v: &serde_json::Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Self {
            name: s("name"),
            insert: s("insert"),
            description: s("description"),
            skill: s("kind") == "skill",
            project: s("scope") == "project",
        }
    }
}

/// How long the zoom-level pill is up, fades included.
pub(super) const ZOOM_TOAST: Duration = Duration::from_millis(1300);
/// How long an error toast stays before it leaves on its own.
pub(super) const NOTICE_HOLD: Duration = Duration::from_secs(6);

/// How long reasoning deltas gather before their rows are rebuilt.
const PUBLISH_BATCH: Duration = Duration::from_millis(33);

/// What a turn's cached file chips were computed under: finished tool
/// calls in the turn, and the turn generation (bumped when a turn ends).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TurnChipKey {
    finished: usize,
    turn_gen: u64,
}

/// The message as sent: a picked command first (the CLIs only expand one
/// that leads the message), then what was typed. Picked bots become inline
/// `@Name` mentions, not detached lines; each is left alone when the text
/// already names that bot. Other references follow, one per line: `@path` for
/// files and folders, a markdown link for an issue (so the agent gets its
/// number, title and address).
fn with_refs(typed: &str, refs: &[MentionItem]) -> String {
    let command = refs.iter().find_map(|item| match item {
        MentionItem::Command(c) => Some(c.insert.as_str()),
        _ => None,
    });
    let mut typed = typed.to_string();
    for item in refs {
        let MentionItem::Bot(bot) = item else {
            continue;
        };
        if keel_proto::bots::mentioned_bot(&typed, std::iter::once(bot)).is_none() {
            let mention = format!("@{}", bot.name.trim());
            if typed.is_empty() {
                typed = mention;
            } else {
                typed.push(' ');
                typed.push_str(&mention);
            }
        }
    }
    let lead = match (command, typed.is_empty()) {
        (Some(command), true) => command.to_string(),
        (Some(command), false) => format!("{command} {typed}"),
        (None, _) => typed,
    };
    let refs: Vec<String> = refs
        .iter()
        .filter_map(|item| match item {
            MentionItem::Command(_) | MentionItem::Bot(_) | MentionItem::Frame(_) => None,
            MentionItem::Path(path) => Some(format!("@{path}")),
            MentionItem::Issue(i) => {
                let title: String = i
                    .title
                    .chars()
                    .filter(|ch| !matches!(ch, '[' | ']'))
                    .collect();
                Some(format!("[#{} {title}]({})", i.iid, i.web_url))
            }
        })
        .collect();
    match (lead.is_empty(), refs.is_empty()) {
        (_, true) => lead,
        (true, false) => refs.join("\n"),
        (false, false) => format!("{lead}\n\n{}", refs.join("\n")),
    }
}

/// Rows the `@` menu shows at most: files, and issues above them.
const MENTION_ROWS: usize = 8;
const MENTION_ISSUE_ROWS: usize = 5;
const MENTION_BOT_ROWS: usize = 5;
const MENTION_COMMAND_ROWS: usize = 10;

/// One row of the `@` menu.
#[derive(Clone, PartialEq)]
enum MentionItem {
    Issue(gitlab::Issue),
    Path(String),
    /// A created bot addressed by `@Name`. Multiple bots dispatch in parallel.
    Bot(keel_proto::bots::Bot),
    /// A native current-board reference inserted as an atomic text token.
    Frame(keel_proto::design_frames::FrameRef),
    /// A card like the rest, but it leads the message when sent.
    Command(SlashCommand),
}

impl MentionItem {
    fn drill_text(&self, drill: bool) -> Option<String> {
        match self {
            Self::Path(path) if drill && path.ends_with('/') => Some(format!("@{path}")),
            _ => None,
        }
    }

    /// Stable identity for a card: the issue's address, path, bot id, or
    /// command insertion.
    fn key(&self) -> String {
        match self {
            MentionItem::Issue(i) => i.web_url.clone(),
            MentionItem::Path(p) => p.clone(),
            MentionItem::Bot(b) => format!("bot:{}", b.id),
            MentionItem::Frame(frame) => format!("frame:{}:{}", frame.id, frame.target_node_id()),
            MentionItem::Command(c) => c.insert.clone(),
        }
    }
}

/// The same range edit removes a picked card query or drills into a folder in
/// either composer, without leaving doubled spaces in surrounding prose.
fn replace_mention_query(
    input: &mut TextareaState,
    mut range: std::ops::Range<usize>,
    text: String,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let value = input.value();
    let value = value.as_str();
    if value.get(range.clone()).is_none() {
        return;
    }
    if text.is_empty()
        && value[..range.start].ends_with(' ')
        && (range.end == value.len() || value[range.end..].starts_with(' '))
    {
        range.start -= 1;
    }
    input.set_selected_range(range, cx);
    input.replace(text, window, cx);
}

fn initial_dm_options(
    chat: &ChatItem,
    active_dm: bool,
    harness: &str,
    external: bool,
    model: &str,
    effort: &str,
) -> Option<serde_json::Value> {
    if !active_dm
        || external
        || chat.harness != harness
        || !chat.model.is_empty()
        || model.is_empty()
    {
        return None;
    }
    Some(serde_json::json!({
        "chat_id": chat.id,
        "model": model,
        "reasoning": effort,
    }))
}

/// Direct single-bot target for a send.
///
/// Explicit recipients take precedence over the author of a quoted bot reply.
/// The engine fans out when there are several explicitly addressed bots.
fn send_target(
    text: &str,
    bots: &keel_proto::bots::BotsStore,
    reply_bot: Option<&str>,
) -> Option<String> {
    let created = bots.bots.iter().filter(|bot| !bot.builtin);
    let mut addressed = keel_proto::bots::addressed_bots(text, created);
    let Some(first) = addressed.next() else {
        return reply_bot
            .and_then(|id| bots.by_id(id))
            .filter(|bot| !bot.builtin)
            .map(|bot| bot.id.clone());
    };
    addressed
        .all(|bot| bot.id == first.id)
        .then(|| first.id.clone())
}

/// The run of consecutive messages around `pos` that `same` accepts:
/// one assistant turn. `pos` itself is assumed to be in it.
/// Collects changed files for a single assistant turn without fabricating `'M'`
/// rows for untouched files merely mentioned in read-only or planning prose.
fn collect_turn_file_changes(
    entries: &[&MsgEntry],
    root: &str,
    roots: &[std::path::PathBuf],
    is_git_repo: bool,
    cached_stats: Option<&GitFileStats>,
) -> Vec<crate::file_changes::FileChange> {
    let root_path = std::path::Path::new(root);
    let mut tool_written: Vec<String> = Vec::new();
    let mut ran_mutating_tool = false;
    let mut in_memory_stats: GitFileStats = HashMap::new();

    for entry in entries {
        for step in &entry.steps {
            let crate::turn::Step::Tools(tools) = step else {
                continue;
            };
            for tool in tools {
                if crate::files::may_write_files(&tool.name, &tool.state) {
                    ran_mutating_tool = true;
                }
                tool_written.extend(crate::files::candidates_in_tool(
                    &tool.name,
                    &tool.state,
                    &tool.summary,
                ));
                // A screenshot the tool returned gets a chip too.
                tool_written.extend(tool.images.iter().cloned());

                if let Some(diff) = &tool.diff {
                    if tool.state == "done" {
                        tool_written.push(diff.path.clone());
                    }
                    let (mut add, mut rem) = (0u32, 0u32);
                    let old_str = diff.old_text.as_deref().unwrap_or("");
                    for (variant, _) in crate::code_block::diff_lines(old_str, &diff.new_text) {
                        match variant {
                            crate::code_block::LineVariant::Added => add += 1,
                            crate::code_block::LineVariant::Removed => rem += 1,
                            _ => {}
                        }
                    }
                    let status = if diff.old_text.is_none() { 'A' } else { 'M' };
                    let rel = std::path::Path::new(&diff.path)
                        .strip_prefix(root_path)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| diff.path.clone());
                    let val = {
                        let stats_entry =
                            in_memory_stats
                                .entry(rel.clone())
                                .or_insert(('M', Some(0), Some(0)));
                        if let Some(cur_add) = stats_entry.1.as_mut() {
                            *cur_add += add;
                        }
                        if let Some(cur_rem) = stats_entry.2.as_mut() {
                            *cur_rem += rem;
                        }
                        if status == 'A' {
                            stats_entry.0 = 'A';
                        }
                        *stats_entry
                    };
                    if rel != diff.path {
                        in_memory_stats.insert(diff.path.clone(), val);
                    }
                }
            }
        }
    }

    let mut text_written: Vec<String> = Vec::new();
    if ran_mutating_tool {
        for entry in entries {
            text_written.extend(crate::files::candidates_in_text(&entry.blocks.full_text));
        }
    }

    if tool_written.is_empty() && text_written.is_empty() {
        return Vec::new();
    }

    let explicit_files = crate::files::resolve_all(tool_written.iter().cloned(), roots);
    let explicit_paths: HashSet<String> = explicit_files.iter().map(|f| f.path.clone()).collect();
    let files = crate::files::resolve_all(tool_written.into_iter().chain(text_written), roots);
    if files.is_empty() {
        return Vec::new();
    }

    let canonical_root = (!root.is_empty()).then(|| {
        root_path
            .canonicalize()
            .unwrap_or_else(|_| root_path.to_path_buf())
    });

    files
        .into_iter()
        .filter_map(|f| {
            let is_explicit = explicit_paths.contains(&f.path);
            let f_path = std::path::Path::new(&f.path);
            let rel = f_path
                .strip_prefix(root_path)
                .ok()
                .or_else(|| {
                    canonical_root
                        .as_deref()
                        .and_then(|cr| f_path.strip_prefix(cr).ok())
                })
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| f.path.clone());
            let git_stat = cached_stats.and_then(|git| git.get(&rel).copied());
            let mem_stat = in_memory_stats
                .get(&rel)
                .or_else(|| in_memory_stats.get(&f.path))
                .copied();

            let (status, added, removed) = if is_explicit {
                git_stat.or(mem_stat).unwrap_or(('M', None, None))
            } else if is_git_repo {
                // Prose-only mentions in a git workspace count only when git
                // confirms the file is actually modified, added, or untracked.
                git_stat?
            } else {
                mem_stat.unwrap_or(('M', None, None))
            };

            Some(crate::file_changes::FileChange {
                path: rel,
                status,
                added,
                removed,
            })
        })
        .collect()
}

fn file_changes_ready(last_turn: bool, status: Option<ChatStatus>, dev_live: bool) -> bool {
    !last_turn
        || (!dev_live
            && !matches!(
                status,
                Some(ChatStatus::Running | ChatStatus::AwaitingInput)
            ))
}

/// Expand explicit and automatically detected outputs after the reply, before callouts.
fn document_rows(changes: Vec<TranscriptBlock>) -> Vec<TranscriptBlock> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for mut row in changes {
        if let TranscriptBlock::FileChanges { id, card, .. } = &mut row {
            for document in card.take_documents() {
                if seen.insert(document.path.clone()) {
                    rows.push(TranscriptBlock::Document {
                        id: format!("{id}#document-{}", document.path),
                        document,
                    });
                }
            }
            if card.files.is_empty() && card.more == 0 {
                continue;
            }
        }
        rows.push(row);
    }
    rows
}

/// A DM can deliver explicit documents without exposing Git changes. The engine
/// uses the validated component name as the UI part id, so `#ui-documents` is
/// distinct from both verified `#ui-files` and heuristically discovered edits.
fn direct_document_rows(
    cards: Vec<TranscriptBlock>,
    cwd: Option<&str>,
) -> Vec<TranscriptBlock> {
    use std::path::Path;

    let Some(cwd) = cwd.filter(|cwd| !cwd.is_empty()).map(Path::new) else {
        return Vec::new();
    };
    let Ok(canonical_root) = cwd.canonicalize() else {
        return Vec::new();
    };
    let explicit = cards
        .into_iter()
        .filter_map(|mut row| {
            let TranscriptBlock::FileChanges { id, card, .. } = &mut row else {
                return None;
            };
            if !id.ends_with("#ui-documents") && !id.contains("#ui-documents-") && !id.contains("#ui-delivery-") {
                return None;
            }
            let allows_html = card.files.len() == 1 && card.more == 0;
            let root = Path::new(&card.root);
            card.files.retain_mut(|file| {
                let target = root.join(&file.path);
                if !target.starts_with(cwd) && !target.starts_with(&canonical_root) {
                    return false;
                }
                let Ok(path) = target.canonicalize() else {
                    return false;
                };
                if !path.starts_with(&canonical_root)
                    || (!id.contains("#ui-delivery-") && !allows_html && keel_proto::document_type(&path).is_none())
                {
                    return false;
                }
                file.path = path.to_string_lossy().into_owned();
                true
            });
            Some(row)
        })
        .collect();
    let mut results = Vec::new();
    for row in document_rows(explicit) {
        match row {
            TranscriptBlock::Document { .. } => results.push(row),
            TranscriptBlock::FileChanges { id, card, .. } if id.contains("#ui-delivery-") => {
                for file in &card.files {
                    let path = card.abs(file);
                    if let Ok(meta) = Path::new(&path).metadata() && meta.is_file() {
                        results.push(TranscriptBlock::Document {
                            id: format!("{id}#document-{path}"),
                            document: crate::file_changes::Document { path, kind: "File", bytes: meta.len() },
                        });
                    }
                }
            }
            _ => {}
        }
    }
    results
}

/// Pull cards out before folding the turn so they can only land after the reply.
fn take_file_changes(rows: &mut Vec<TranscriptBlock>, show: bool) -> Vec<TranscriptBlock> {
    let cards = rows.extract_if(.., |row| matches!(row, TranscriptBlock::FileChanges { .. }));
    if show {
        cards.collect()
    } else {
        cards.for_each(drop);
        Vec::new()
    }
}

fn turn_span(order: &[String], pos: usize, same: impl Fn(&String) -> bool) -> (usize, usize) {
    let mut start = pos;
    while start > 0 && same(&order[start - 1]) {
        start -= 1;
    }
    let mut end = pos;
    while end + 1 < order.len() && same(&order[end + 1]) {
        end += 1;
    }
    (start, end)
}

#[cfg(test)]
mod turn_tests {
    use super::turn_span;

    #[test]
    fn subagent_projection_preserves_live_siblings_and_never_settles_to_done() {
        let mut rows = vec![super::TranscriptBlock::Subagent {
            id: "record".into(), subagent_id: "a".into(), name: "subagent".into(),
            state: "running".into(), summary: "read".into(),
        }];
        super::settle_stale_live_rows(&mut rows, false);
        assert!(matches!(&rows[0], super::TranscriptBlock::Subagent { state, .. } if state == "running"));
        super::settle_stale_live_rows(&mut rows, true);
        assert!(matches!(&rows[0], super::TranscriptBlock::Subagent { state, .. } if state == "interrupted"));
    }

    #[test]
    fn subagent_failure_stays_out_of_the_turn_label() {
        let mut rows = vec![super::TranscriptBlock::SubagentGroup {
            id: "m#subs-a".into(),
            counts: crate::subagent_state::ChildCounts {
                done: 1,
                failed: 1,
                ..Default::default()
            },
            expanded: false,
        }];
        rows.push(super::TranscriptBlock::ToolGroup {
            id: "m#tools".into(),
            tools: (0..17)
                .map(|i| crate::markdown::ToolEntry {
                    tool_id: format!("tool-{i}"),
                    name: "read".into(),
                    state: if i == 0 { "error" } else { "done" }.into(),
                    ..Default::default()
                })
                .collect(),
            expanded: false,
            overrides: vec![],
        });
        for expanded in [false, true] {
            let summary = super::worked_summary_at(&rows, "m#worked".into(), expanded, false, 0);
            assert!(matches!(
                summary,
                Some(super::TranscriptBlock::TurnSummary { label, failed: false, .. })
                    if label == "17 tool calls · 2 subagents"
            ));
        }
        if let super::TranscriptBlock::SubagentGroup { counts, .. } = &mut rows[0] {
            counts.done = 0;
            counts.running = 1;
        }
        assert_eq!(super::current_step_at(&rows, 0).0, "Running subagent");
    }

    #[test]
    fn subagent_summary_has_one_level_of_live_detail() {
        let rows = [super::TranscriptBlock::SubagentGroup {
            id: "m#subs-a".into(),
            counts: crate::subagent_state::ChildCounts {
                running: 2,
                ..Default::default()
            },
            expanded: false,
        }];
        for (expanded, expected) in [(false, "Running 2 subagents"), (true, "Activity")] {
            let summary = super::worked_summary_at(&rows, "m#worked".into(), expanded, true, 0);
            assert!(
                matches!(summary, Some(super::TranscriptBlock::TurnSummary { label, live: true, .. }) if label == expected)
            );
        }
    }

    #[test]
    fn live_status_names_fresh_subagents_by_count_not_as_a_bot() {
        use super::TranscriptBlock;
        let sub = |id: &str, name: &str, state: &str| TranscriptBlock::Subagent {
            id: format!("m#sub-{id}"),
            subagent_id: id.into(),
            name: name.into(),
            state: state.into(),
            summary: String::new(),
        };
        let one = vec![sub("a", "subagent", "running")];
        assert_eq!(super::current_step_at(&one, 1_000).0, "Running subagent");
        let two = vec![
            sub("a", "subagent", "running"),
            sub("b", "subagent", "running"),
            sub("c", "subagent", "done"),
        ];
        assert_eq!(
            super::current_step_at(&two, 1_000).0,
            "Running 2 subagents"
        );
        for name in ["", "bot:scout"] {
            let unnamed = vec![sub("a", name, "running")];
            assert_eq!(
                super::current_step_at(&unnamed, 1_000).0,
                "Running subagent"
            );
        }
        // Other agents keep their own wording.
        let named = vec![sub("a", "explore", "running")];
        assert_eq!(
            super::current_step_at(&named, 1_000).0,
            "Running explore agent"
        );
    }

    #[test]
    fn multiline_user_prompt_has_one_transcript_row_after_echo_and_reload() {
        use super::{MessageBlockState, MsgEntry, TranscriptBlock, TranscriptState};

        let prompt = "Inspect this repo:\n\nRead `src/main.rs`.\nRead `src/lib.rs`.";
        let make_entry = || MsgEntry {
            role: "user".into(),
            bot_id: None,
            blocks: MessageBlockState::new("prompt".into()),
            steps: Vec::new(),
            images: Vec::new(),
            design_refs: Vec::new(),
        };
        let mut echo = make_entry();
        echo.blocks.set_text(prompt);
        echo.blocks.reparse_tail();
        let rows = echo.standalone_rows();
        let [TranscriptBlock::UserMessage { id, blocks, .. }] = rows.as_slice() else {
            panic!("expected one bubble for the entire user message");
        };
        assert_eq!(id, "prompt#bubble");
        assert!(matches!(blocks.as_slice(), [
            TranscriptBlock::Paragraph { .. },
            TranscriptBlock::Paragraph { content, .. },
        ] if content == "Read src/main.rs.\nRead src/lib.rs."));

        let mut history = make_entry();
        history.blocks.set_text(prompt);
        history.blocks.reparse_tail();
        assert_eq!(history.standalone_rows(), rows);
        let mut transcript = TranscriptState::new(true);
        transcript.upsert_message("prompt", "user", rows);
        assert_eq!(transcript.items.len(), 1);
        assert_eq!(
            crate::transcript::message_text(&transcript.items, 0).as_deref(),
            Some(prompt)
        );
        assert_eq!(transcript.user_points().len(), 1);
    }

    #[test]
    fn read_only_or_clean_prose_mentions_never_emit_false_file_changes() {
        use super::{GitFileStats, MessageBlockState, MsgEntry, collect_turn_file_changes};
        use crate::markdown::ToolEntry;
        use crate::turn::Step;
        use std::collections::HashMap;

        let dir = std::env::temp_dir().join(format!("keel-turn-files-{}", std::process::id()));
        let util_dir = dir.join("src/utils");
        std::fs::create_dir_all(&util_dir).unwrap();
        let file = util_dir.join("format-currency.ts");
        std::fs::write(&file, "export function formatCurrency() {}\n").unwrap();
        let root = dir.to_string_lossy().into_owned();
        let roots = vec![dir.clone()];

        // 1. Read-only turn mentioning existing file alongside words like "changed" / "added"
        let mut ro_entry = MsgEntry {
            role: "assistant".into(),
            bot_id: None,
            blocks: MessageBlockState::new("a1".into()),
            steps: vec![Step::Tools(vec![ToolEntry {
                tool_id: "t1".into(),
                name: "read".into(),
                summary: "src/utils/format-currency.ts".into(),
                state: "done".into(),
                ..Default::default()
            }])],
            images: Vec::new(),
            design_refs: Vec::new(),
        };
        ro_entry.blocks.set_text(
            "## What changes\n1. Added zero-amount handling in `src/utils/format-currency.ts`.",
        );
        assert!(
            collect_turn_file_changes(&[&ro_entry], &root, &roots, true, None).is_empty(),
            "read-only turns must not render FileChanges"
        );

        // 2. Shell command ran (e.g. curl/glab), prose mentions an untouched tracked file, git is clean
        let mut bash_clean = MsgEntry {
            role: "assistant".into(),
            bot_id: None,
            blocks: MessageBlockState::new("a2".into()),
            steps: vec![Step::Tools(vec![ToolEntry {
                tool_id: "t2".into(),
                name: "bash".into(),
                summary: "glab issue view 944".into(),
                state: "done".into(),
                ..Default::default()
            }])],
            images: Vec::new(),
            design_refs: Vec::new(),
        };
        bash_clean
            .blocks
            .set_text("Updated plan for `src/utils/format-currency.ts`.");
        let empty_git: GitFileStats = HashMap::new();
        assert!(
            collect_turn_file_changes(&[&bash_clean], &root, &roots, true, Some(&empty_git))
                .is_empty(),
            "clean git files mentioned only in prose must not be fabricated as 'M'"
        );

        // 3. Explicit edit tool always surfaces the edited file immediately
        let edit_entry = MsgEntry {
            role: "assistant".into(),
            bot_id: None,
            blocks: MessageBlockState::new("a3".into()),
            steps: vec![Step::Tools(vec![ToolEntry {
                tool_id: "t3".into(),
                name: "edit".into(),
                summary: "src/utils/format-currency.ts".into(),
                state: "done".into(),
                ..Default::default()
            }])],
            images: Vec::new(),
            design_refs: Vec::new(),
        };
        let changes = collect_turn_file_changes(&[&edit_entry], &root, &roots, true, None);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "src/utils/format-currency.ts");
        assert_eq!(changes[0].status, 'M');

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_turn_runs_between_user_messages() {
        let order: Vec<String> = ["u1", "a1", "a2", "a3", "u2", "a4"]
            .map(String::from)
            .to_vec();
        let assistant = |m: &String| m.starts_with('a');
        assert_eq!(turn_span(&order, 2, assistant), (1, 3));
        assert_eq!(turn_span(&order, 1, assistant), (1, 3));
        assert_eq!(turn_span(&order, 5, assistant), (5, 5));
    }

    #[test]
    fn is_step_row_identifies_work_blocks() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        assert!(super::is_step_row(&TranscriptBlock::Reasoning {
            id: "m#reasoning0".into(),
            content: "thinking".into(),
            expanded: false,
        }));
        let tool = ToolEntry {
            tool_id: "t1".into(),
            name: "bash".into(),
            summary: "ls".into(),
            state: "done".into(),
            started_ms: Some(100),
            ended_ms: Some(200),
            images: Vec::new(),
            ..Default::default()
        };
        assert!(super::is_step_row(&TranscriptBlock::ToolGroup {
            id: "m#tools0".into(),
            tools: vec![tool],
            expanded: false,
            overrides: Vec::new(),
        }));
        assert!(super::is_step_row(&TranscriptBlock::Shots {
            id: "m#tools0#shots".into(),
            paths: vec!["/path/screenshot.png".into()],
        }));
        assert!(!super::is_step_row(&TranscriptBlock::Shots {
            id: "m#p1".into(),
            paths: vec!["/path/image.png".into()],
        }));
        assert!(super::is_step_row(&TranscriptBlock::Plan {
            id: "m#plan".into(),
            entries: Vec::new(),
            live: false,
            expanded: None,
        }));
        assert!(super::is_step_row(&TranscriptBlock::Subagent {
            id: "m#sub-1".into(),
            subagent_id: "1".into(),
            name: "agent".into(),
            state: "done".into(),
            summary: "".into(),
        }));
        assert!(!super::is_step_row(&TranscriptBlock::Paragraph {
            id: "m#t0".into(),
            content: "Hello".into(),
            spans: Vec::new(),
        }));
    }

    #[test]
    fn trace_counts_leaf_calls_and_restores_notes_without_moving_the_reply() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        let tool = |id: &str, name: &str, state: &str| ToolEntry {
            tool_id: id.into(),
            name: name.into(),
            state: state.into(),
            ..Default::default()
        };
        let note = |id: &str| TranscriptBlock::Reasoning {
            id: id.into(),
            content: "Note".into(),
            expanded: true,
        };
        let rows = vec![
            note("a#first"),
            TranscriptBlock::ToolGroup {
                id: "a#tools".into(),
                expanded: false,
                overrides: vec![],
                tools: vec![
                    tool("s", "script", "done"),
                    tool("s/script/1", "read", "done"),
                    tool("s/script/1", "read", "done"),
                    tool("s/script/2", "edit", "error"),
                    tool("other", "script", "done"),
                ],
            },
            note("b#last"),
            TranscriptBlock::Paragraph {
                id: "b#reply".into(),
                content: "Result".into(),
                spans: vec![],
            },
        ];
        let summary = super::worked_summary(&rows, "a#worked".into(), true, false).unwrap();
        assert!(
            matches!(&summary, TranscriptBlock::TurnSummary { label, failed: false, .. }
            if label == "3 tool calls")
        );
        let mut full = super::fold_turn_rows(rows, summary, true, false);
        let mut short = full.clone();
        super::group_trace_notes(&mut short, "a", &Default::default());
        assert!(matches!(
            short[1],
            TranscriptBlock::TraceNotes {
                count: 2,
                expanded: false,
                ..
            }
        ));
        assert_eq!(
            short.iter().map(TranscriptBlock::id).collect::<Vec<_>>(),
            ["a#worked", "a#trace-notes", "a#tools", "b#reply"]
        );
        super::group_trace_notes(&mut full, "a", &["a#trace-notes".to_string()].into());
        assert_eq!(
            full.iter().map(TranscriptBlock::id).collect::<Vec<_>>(),
            [
                "a#worked",
                "a#trace-notes",
                "a#first",
                "a#tools",
                "b#last",
                "b#reply"
            ]
        );
        assert!(matches!(
            full[2],
            TranscriptBlock::Reasoning { expanded: true, .. }
        ));
    }

    #[test]
    fn worked_summary_collapses_to_show_and_hide_works() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        let done_tool = ToolEntry {
            tool_id: "t1".into(),
            name: "bash".into(),
            summary: "ls".into(),
            state: "done".into(),
            started_ms: Some(100),
            ended_ms: Some(200),
            images: Vec::new(),
            ..Default::default()
        };
        let rows = vec![
            TranscriptBlock::Reasoning {
                id: "m#reasoning0".into(),
                content: "thinking".into(),
                expanded: false,
            },
            TranscriptBlock::ToolGroup {
                id: "m#tools0".into(),
                tools: vec![done_tool.clone()],
                expanded: false,
                overrides: Vec::new(),
            },
            TranscriptBlock::Paragraph {
                id: "m#t0".into(),
                content: "Done!".into(),
                spans: Vec::new(),
            },
        ];

        // Collapsed state
        let summary_closed = super::worked_summary(&rows, "m#worked".into(), false, false).unwrap();
        let TranscriptBlock::TurnSummary {
            label,
            failed,
            expanded,
            ..
        } = summary_closed
        else {
            panic!()
        };
        assert_eq!(label, "1 tool call");
        assert!(!failed);
        assert!(!expanded);

        // Expanded state
        let summary_open = super::worked_summary(&rows, "m#worked".into(), true, false).unwrap();
        let TranscriptBlock::TurnSummary {
            label,
            failed,
            expanded,
            ..
        } = summary_open
        else {
            panic!()
        };
        assert_eq!(label, "1 tool call");
        assert!(!failed);
        assert!(expanded);

        // A running tool collapses to that step's own title.
        let running_tool = ToolEntry {
            state: "running".into(),
            ..done_tool.clone()
        };
        let running_rows = vec![TranscriptBlock::ToolGroup {
            id: "m#tools0".into(),
            tools: vec![running_tool],
            expanded: false,
            overrides: Vec::new(),
        }];
        let running = super::worked_summary(&running_rows, "m#worked".into(), false, true).unwrap();
        let TranscriptBlock::TurnSummary { label, live, .. } = running else {
            panic!()
        };
        assert!(live);
        assert_eq!(label, "Running a command");

        // Duration formatted when >= 1s
        let timed_tool1 = ToolEntry {
            started_ms: Some(1000),
            ended_ms: Some(2000),
            ..done_tool.clone()
        };
        let timed_tool2 = ToolEntry {
            tool_id: "t2".into(),
            started_ms: Some(2000),
            ended_ms: Some(3400),
            ..done_tool.clone()
        };
        let timed_rows = vec![TranscriptBlock::ToolGroup {
            id: "m#tools0".into(),
            tools: vec![timed_tool1.clone(), timed_tool2],
            expanded: false,
            overrides: Vec::new(),
        }];
        let timed_summary =
            super::worked_summary(&timed_rows, "m#worked".into(), false, false).unwrap();
        let TranscriptBlock::TurnSummary { label, failed, .. } = timed_summary else {
            panic!()
        };
        assert_eq!(label, "2 tool calls · 2.4s");
        assert!(!failed);

        // > 60 seconds formats in minutes (e.g. 158.1s -> 2m 38s)
        let min_tool2 = ToolEntry {
            tool_id: "t2".into(),
            started_ms: Some(2000),
            ended_ms: Some(1000 + 158_100),
            ..done_tool.clone()
        };
        let min_rows = vec![TranscriptBlock::ToolGroup {
            id: "m#tools0".into(),
            tools: vec![timed_tool1.clone(), min_tool2],
            expanded: false,
            overrides: Vec::new(),
        }];
        let min_summary =
            super::worked_summary(&min_rows, "m#worked".into(), false, false).unwrap();
        let TranscriptBlock::TurnSummary { label, .. } = min_summary else {
            panic!()
        };
        assert_eq!(label, "2 tool calls · 2m 38s");

        // > 60 minutes formats in hours
        let hour_tool2 = ToolEntry {
            tool_id: "t2".into(),
            started_ms: Some(2000),
            ended_ms: Some(1000 + 3_665_000),
            ..done_tool.clone()
        };
        let hour_rows = vec![TranscriptBlock::ToolGroup {
            id: "m#tools0".into(),
            tools: vec![timed_tool1, hour_tool2],
            expanded: false,
            overrides: Vec::new(),
        }];
        let hour_summary =
            super::worked_summary(&hour_rows, "m#worked".into(), false, false).unwrap();
        let TranscriptBlock::TurnSummary { label, .. } = hour_summary else {
            panic!()
        };
        assert_eq!(label, "2 tool calls · 1h 1m 5s");

        // Even when tools encountered errors, the turn summary stays regular and non-misleading
        let failed_tool = ToolEntry {
            state: "error".into(),
            ..done_tool
        };
        let failed_rows = vec![TranscriptBlock::ToolGroup {
            id: "m#tools0".into(),
            tools: vec![failed_tool],
            expanded: false,
            overrides: Vec::new(),
        }];
        let failed_summary =
            super::worked_summary(&failed_rows, "m#worked".into(), false, false).unwrap();
        let TranscriptBlock::TurnSummary { label, failed, .. } = failed_summary else {
            panic!()
        };
        assert_eq!(label, "1 tool call");
        assert!(!failed);
    }

    #[test]
    fn live_trace_names_the_current_step() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        use crate::trace::PlanItem;
        let memory = TranscriptBlock::ToolGroup {
            id: "m#tools".into(),
            tools: vec![ToolEntry {
                tool_id: "t".into(),
                name: "memory_read".into(),
                state: "running".into(),
                ..ToolEntry::default()
            }],
            expanded: false,
            overrides: Vec::new(),
        };
        let summary = super::worked_summary(&[memory], "m#worked".into(), false, true).unwrap();
        let TranscriptBlock::TurnSummary { label, live, .. } = summary else {
            panic!()
        };
        assert!(live);
        assert_eq!(label, "Reading memory");

        let plan = TranscriptBlock::Plan {
            id: "m#plan".into(),
            entries: vec![PlanItem {
                content: "Adjust the memory icon".into(),
                status: "in_progress".into(),
                priority: None,
            }],
            live: true,
            expanded: None,
        };
        let summary = super::worked_summary(&[plan], "m#worked".into(), false, true).unwrap();
        let TranscriptBlock::TurnSummary { label, .. } = summary else {
            panic!()
        };
        assert_eq!(label, "Adjust the memory icon");

        let thinking = TranscriptBlock::Reasoning {
            id: "m#r".into(),
            content: "…".into(),
            expanded: false,
        };
        let summary = super::worked_summary(&[thinking], "m#worked".into(), false, true).unwrap();
        let TranscriptBlock::TurnSummary { label, .. } = summary else {
            panic!()
        };
        assert_eq!(label, "Thinking");
    }

    #[test]
    fn collapsed_loader_never_shows_raw_commands_or_paths() {
        use crate::markdown::{ToolEntry, TranscriptBlock};

        // 1. Unlabelled failing bash command never leaks raw shell text.
        let failing_bash = ToolEntry {
            tool_id: "b1".into(),
            name: "bash".into(),
            state: "error".into(),
            detail: "pwd && git remote get-url origin && glab --version".into(),
            ..ToolEntry::default()
        };
        // Expanded trace keeps its detailed title.
        assert!(
            crate::trace::TraceStep::from(&failing_bash)
                .title()
                .contains("pwd &&")
        );
        let rows = vec![TranscriptBlock::ToolGroup {
            id: "m#tools".into(),
            tools: vec![failing_bash],
            expanded: false,
            overrides: Vec::new(),
        }];
        let (label, failed) = super::current_step_at(&rows, 1_000);
        assert!(failed);
        assert_eq!(label, "Command failed");
        assert!(matches!(
            super::worked_summary_at(&rows, "m#worked".into(), false, true, 1_000),
            Some(TranscriptBlock::TurnSummary { label, .. }) if label == "Working"
        ));

        // 2. Unlabelled read/search/edit tools use plain-English fallbacks.
        for (name, detail, expected) in [
            ("bash", "cargo test --workspace", "Running a command"),
            ("read", "/Users/kevin/secret/file.rs", "Reading files"),
            ("search", "fn current_step_at", "Searching the project"),
            ("edit", "crates/ui/src/view/mod.rs", "Editing files"),
        ] {
            let rows = vec![TranscriptBlock::ToolGroup {
                id: "m#tools".into(),
                tools: vec![ToolEntry {
                    tool_id: "t".into(),
                    name: name.into(),
                    state: "running".into(),
                    detail: detail.into(),
                    ..ToolEntry::default()
                }],
                expanded: false,
                overrides: Vec::new(),
            }];
            let (label, failed) = super::current_step_at(&rows, 1_000);
            assert!(!failed);
            assert_eq!(label, expected);
        }

        // 3. Labelled parent `script` keeps its label while an unlabelled `/script/` child runs or fails.
        let rows = vec![TranscriptBlock::ToolGroup {
            id: "m#tools".into(),
            tools: vec![
                ToolEntry {
                    tool_id: "call_s1".into(),
                    name: "script".into(),
                    state: "running".into(),
                    label: "Getting the gitlab issues in this project".into(),
                    ..ToolEntry::default()
                },
                ToolEntry {
                    tool_id: "call_s1/script/1".into(),
                    name: "bash".into(),
                    state: "running".into(),
                    detail: "pwd && git remote get-url origin && glab repo view".into(),
                    ..ToolEntry::default()
                },
            ],
            expanded: false,
            overrides: Vec::new(),
        }];
        let (label, failed) = super::current_step_at(&rows, 1_000);
        assert!(!failed);
        assert_eq!(label, "Getting the gitlab issues in this project");
    }

    #[test]
    fn multi_tool_reasoning_hysteresis_prevents_flicker() {
        use crate::markdown::{ToolEntry, TranscriptBlock};

        let tool1_done = TranscriptBlock::ToolGroup {
            id: "m#tools1".into(),
            tools: vec![ToolEntry {
                tool_id: "t1".into(),
                name: "read_file".into(),
                state: "done".into(),
                label: "Reading config".into(),
                started_ms: Some(9_000),
                ended_ms: Some(10_000),
                ..ToolEntry::default()
            }],
            expanded: false,
            overrides: Vec::new(),
        };

        let thinking = TranscriptBlock::Reasoning {
            id: "m#r1".into(),
            content: "Analyzing configuration details...".into(),
            expanded: false,
        };

        let rows = vec![tool1_done.clone(), thinking.clone()];

        // 1. Initial inter-tool reasoning at 150ms (< 400ms): holds tool 1 label
        let (label, failed) = super::current_step_at(&rows, 10_150);
        assert_eq!(label, "Reading config");
        assert!(!failed);

        let summary =
            super::worked_summary_at(&rows, "m#worked".into(), false, true, 10_150).unwrap();
        let TranscriptBlock::TurnSummary {
            label: sum_label,
            live,
            ..
        } = summary
        else {
            panic!();
        };
        assert!(live);
        assert_eq!(sum_label, "Reading config");

        // 2. Near end of hysteresis at 390ms (< 400ms): still holds tool 1 label
        let (label, _) = super::current_step_at(&rows, 10_390);
        assert_eq!(label, "Reading config");

        // 3. Exceeded 400ms: hysteresis expires, transitions to "Thinking"
        let (label, _) = super::current_step_at(&rows, 10_450);
        assert_eq!(label, "Thinking");

        let summary_expired =
            super::worked_summary_at(&rows, "m#worked".into(), false, true, 10_450).unwrap();
        let TranscriptBlock::TurnSummary {
            label: sum_expired, ..
        } = summary_expired
        else {
            panic!();
        };
        assert_eq!(sum_expired, "Thinking");

        // 4. If Tool 2 starts running at 10_250ms (during hysteresis): immediate transition to Tool 2
        let tool2_running = TranscriptBlock::ToolGroup {
            id: "m#tools2".into(),
            tools: vec![ToolEntry {
                tool_id: "t2".into(),
                name: "write_file".into(),
                state: "running".into(),
                label: "Writing migration".into(),
                started_ms: Some(10_250),
                ..ToolEntry::default()
            }],
            expanded: false,
            overrides: Vec::new(),
        };
        let rows_multi = vec![tool1_done, thinking.clone(), tool2_running];
        let (label, _) = super::current_step_at(&rows_multi, 10_250);
        assert_eq!(label, "Writing migration");

        // 5. Initial reasoning (no prior completed tools): immediately "Thinking" with no delay
        let (label, _) = super::current_step_at(&[thinking], 10_000);
        assert_eq!(label, "Thinking");
    }

    #[test]
    fn live_line_swaps_and_the_latest_wording_wins() {
        use super::next_step_line;
        use crate::trace_view::{STEP_ENTER, STEP_RETARGET};
        let t0 = std::time::Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let mut line = next_step_line(None, "Thinking", t0);
        assert!(line.from.is_none());
        line.shown_w = Some(60.);
        // Same wording: nothing moves.
        let line = next_step_line(Some(line), "Thinking", ms(10));
        assert!(line.from.is_none());
        // A new wording swaps from the old one, fully shown.
        let mut line = next_step_line(Some(line), "Running ls", ms(1000));
        let swap = line.from.clone().unwrap();
        assert_eq!(
            (swap.from.as_str(), swap.alpha, swap.lift),
            ("Thinking", 1., 0.)
        );
        assert_eq!(swap.from_w, Some(60.));
        line.shown_w = Some(80.);
        line.from.as_mut().unwrap().to_w = Some(80.);
        // Replaced before it was readable: same swap, new words, no restart.
        let line = next_step_line(Some(line), "Running ps", ms(1000) + STEP_RETARGET / 2);
        let swap = line.from.clone().unwrap();
        assert_eq!(
            (line.shown.as_str(), swap.from.as_str()),
            ("Running ps", "Thinking")
        );
        assert_eq!(swap.at, ms(1000));
        // Replaced mid-arrival: leaves from where it was, not from full.
        let mid = ms(1000) + swap.delay + STEP_ENTER / 2;
        let line = next_step_line(Some(line), "Running kill", mid);
        let swap = line.from.clone().unwrap();
        assert_eq!((swap.from.as_str(), swap.at), ("Running ps", mid));
        assert!(swap.alpha > 0. && swap.alpha < 1.);
        assert!(swap.lift < 0.);
        // Back to words still leaving: reverse from their current opacity.
        let line = next_step_line(Some(line), "Running ps", mid + STEP_RETARGET / 2);
        let reversal = line.from.as_ref().unwrap();
        assert!(reversal.enter_alpha > 0. && reversal.enter_alpha < 1.);
        assert_eq!(reversal.from, "Running kill");
        assert_eq!(line.shown, "Running ps");
        // Settled: a later change starts a fresh swap.
        let line = next_step_line(Some(line), "Writing", mid + STEP_ENTER * 2);
        let swap = line.from.unwrap();
        assert_eq!(
            (swap.from.as_str(), swap.alpha, swap.lift),
            ("Running ps", 1., 0.)
        );
    }

    #[test]
    fn tool_label_arrival_and_updates_keep_the_current_width() {
        use super::next_step_line;
        let now = std::time::Instant::now();
        let ms = |n| now + std::time::Duration::from_millis(n);
        for initial in ["Working", "Read", "Reading payroll logic"] {
            let mut line = next_step_line(None, initial, now);
            line.shown_w = Some(60.);
            let mut line = next_step_line(Some(line), "Reading the on/off cycle logic", ms(1000));
            line.from.as_mut().unwrap().to_w = Some(220.);
            let width = line.from.as_ref().unwrap().arrival_at(ms(1030)).2.unwrap();
            let mut line = next_step_line(Some(line), "Checking payroll rules", ms(1030));
            let swap = line.from.as_mut().unwrap();
            assert_eq!(swap.at, ms(1000)); // latest wins, without restarting the fade
            assert_eq!(swap.from_w, Some(width));
            swap.to_w = Some(150.);
            assert_eq!(swap.arrival_at(ms(1030)).2, Some(width));
            // Glides one way to the new width, never past it, and is done
            // within the swap.
            let toward = |w: f32| {
                if width >= 150. {
                    w <= width && w >= 150.
                } else {
                    w >= width && w <= 150.
                }
            };
            let mut previous = width;
            for elapsed in 1..=200 {
                let current = swap.arrival_at(ms(1030 + elapsed)).2.unwrap();
                assert!(toward(current));
                assert!((current - 150.).abs() <= (previous - 150.).abs() + 1e-3);
                previous = current;
            }
            assert_eq!(previous, 150.);
            assert!(!swap.running(ms(1030 + 200)));
        }
    }

    #[test]
    fn thinking_and_working_stay_visible_until_full_title_can_crossfade() {
        use super::{StepLine, next_step_line};
        use crate::trace_view::STEP_DELAY;
        let now = std::time::Instant::now();
        let ms = |n| now + std::time::Duration::from_millis(n);
        for placeholder in ["Thinking", "Working"] {
            let mut line = next_step_line(None, placeholder, now);
            line.shown_w = Some(56.);
            let line = next_step_line(Some(line), "Reading the on/off cycle logic", ms(1000));
            let swap = line.from.as_ref().unwrap();
            assert_eq!(swap.from, placeholder);
            assert_eq!(swap.delay, STEP_DELAY);
            // Synchronized bloom: crossfade and width glide begin concurrently (no ghost box)
            let (enter, exit) = swap.progress(ms(1040));
            assert!(
                enter > 0.2 && enter < 0.85,
                "incoming title blooms in with width, enter={enter}"
            );
            assert!(
                exit > 0.05 && exit < 0.8,
                "outgoing title dissolves smoothly, exit={exit}"
            );
            let mut measured = swap.clone();
            measured.to_w = Some(180.);
            let (alpha, _, width) = measured.arrival_at(ms(1100));
            assert!(
                width.unwrap() > 56. && width.unwrap() < 180.,
                "width glides smoothly"
            );
            assert!(
                alpha > 0.5 && alpha < 1.0,
                "placeholder crossfades in real time, alpha={alpha}"
            );
            assert!(
                measured.progress(ms(1100)).1 < 1.,
                "outgoing title overlaps arrival"
            );
        }
        // Generative → generative also transitions with unified physical ease
        let settled = StepLine {
            shown: "Reading the on/off cycle logic".into(),
            shown_w: Some(180.),
            from: None,
        };
        let line = next_step_line(Some(settled), "Checking payroll rules", ms(2000));
        let swap = line.from.as_ref().unwrap();
        assert_eq!(swap.delay, STEP_DELAY);
        let (alpha, _, _) = swap.arrival_at(ms(2040));
        assert!(
            alpha > 0.2 && alpha < 0.85,
            "generative swaps bloom in immediately without disjoint pause, alpha={alpha}"
        );
    }

    #[test]
    fn stable_agent_label_does_not_animate_on_completion_or_republish() {
        use super::next_step_line;
        use crate::markdown::ToolEntry;
        let now = std::time::Instant::now();
        let mut tool = ToolEntry {
            label: "Reading payroll logic".into(),
            state: "running".into(),
            ..Default::default()
        };
        let line = next_step_line(None, &crate::trace::TraceStep::from(&tool).title(), now);
        tool.state = "done".into();
        let line = next_step_line(
            Some(line),
            &crate::trace::TraceStep::from(&tool).title(),
            now,
        );
        assert!(line.from.is_none());
    }

    #[test]
    fn opening_narration_is_held_until_it_is_an_answer() {
        use crate::markdown::TranscriptBlock;
        let para = |text: &str| TranscriptBlock::Paragraph {
            id: "m#t0".into(),
            content: text.into(),
            spans: Vec::new(),
        };
        assert!(super::opening_is_provisional(&[para(
            "I'll look up the oncycle docs."
        )]));
        assert!(!super::opening_is_provisional(&[para(&"word ".repeat(80))]));
        assert!(!super::opening_is_provisional(&[
            para("Hi."),
            TranscriptBlock::Paragraph {
                id: "m#t1".into(),
                content: "More.".into(),
                spans: Vec::new()
            }
        ]));
    }

    #[test]
    fn dm_keeps_long_prose_together_and_separates_attachments() {
        use super::{TurnLayout, present_turn_rows};
        use crate::markdown::TranscriptBlock;
        let paragraph = |id: &str| TranscriptBlock::Paragraph {
            id: id.into(),
            content: "A longer answer. ".repeat(80),
            spans: Vec::new(),
        };
        let rows = vec![
            paragraph("first"),
            paragraph("second"),
            TranscriptBlock::Code {
                id: "code".into(),
                language: None,
                content: "x".into(),
                line_count: 1,
                spans: Vec::new(),
                closed: true,
                run: None,
            },
            TranscriptBlock::Table {
                id: "table".into(),
                align: Vec::new(),
                header: Vec::new(),
                rows: Vec::new(),
            },
            paragraph("last"),
        ];
        for streaming in [true, false] {
            let direct = present_turn_rows("m", rows.clone(), None, TurnLayout::Direct, false, streaming);
            assert!(matches!(&direct[..], [
                TranscriptBlock::UserMessage { blocks, .. },
                TranscriptBlock::Code { .. },
                TranscriptBlock::Table { .. },
                TranscriptBlock::UserMessage { blocks: end, .. },
            ] if blocks.len() == 2 && end.len() == 1));
            assert_eq!(direct[0].id(), "m#bot-bubble-0");
            assert_eq!(direct[3].id(), "m#bot-bubble-1");
            let shared = present_turn_rows("m", rows.clone(), None, TurnLayout::SharedBot, false, streaming);
            assert!(matches!(&shared[..], [TranscriptBlock::UserMessage { blocks, .. }] if blocks.len() == 5));
        }
    }

    #[test]
    fn teammate_inspections_are_private_and_agent_previews_are_unchanged() {
        use super::{TranscriptBlock, TurnLayout, present_turn_rows};
        let image = |id: &str| TranscriptBlock::Shots {
            id: id.into(), paths: vec!["first.png".into(), "second.png".into()],
        };
        for live in [true, false] {
            for layout in [TurnLayout::Direct, TurnLayout::SharedBot] {
                let rows = vec![image("m#tools0#shots"), image("m#ui-images")];
                let result = present_turn_rows("m", rows, None, layout, false, live);
                if live {
                    assert!(result.is_empty());
                } else {
                    assert_eq!(result.len(), 1);
                    assert_eq!(result[0].id(), "m#ui-images");
                }
            }
            let rows = vec![image("m#tools0#shots")];
            let result = present_turn_rows("m", rows, None, TurnLayout::Agent, false, live);
            assert_eq!(result[0].id(), "m#tools0#shots");
        }
    }

    #[test]
    fn dm_work_has_no_disclosure_or_counts_even_with_expand_steps() {
        use super::{TranscriptBlock, TurnLayout, present_turn_rows, worked_summary};
        let rows = vec![
            TranscriptBlock::ToolOutcomeSummary {
                id: "outcome".into(), label: "3 calls".into(),
            },
            TranscriptBlock::Reasoning {
                id: "notes".into(), content: "private".into(), expanded: false,
            },
            TranscriptBlock::ToolGroup {
                id: "tool".into(),
                tools: vec![crate::markdown::ToolEntry {
                    tool_id: "t".into(), name: "bash".into(), state: "running".into(),
                    ..Default::default()
                }],
                expanded: false, overrides: vec![],
            },
        ];
        for streaming in [false, true] {
            for open in [false, true] {
                let summary = worked_summary(&rows, "m#worked".into(), open, streaming);
                let projected = present_turn_rows(
                    "m", rows.clone(), summary, TurnLayout::Direct, open, streaming,
                );
                assert_eq!(projected.len(), 1);
                assert_eq!(projected[0].id(), "tool");
                assert!(crate::transcript::is_bot_hidden_trace_block(&projected[0]));
            }
        }
    }

    #[test]
    fn bot_preamble_stays_visible_before_during_and_after_tools() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        let preamble = TranscriptBlock::Paragraph {
            id: "m#opening".into(),
            content: "I'll check recent reporting.".into(),
            spans: Vec::new(),
        };
        let reasoning = TranscriptBlock::Reasoning {
            id: "m#reasoning".into(),
            content: "Choosing sources".into(),
            expanded: false,
        };
        let tool = |state: &str| TranscriptBlock::ToolGroup {
            id: "m#tools".into(),
            tools: vec![ToolEntry {
                name: "web_search".into(),
                state: state.into(),
                ..Default::default()
            }],
            expanded: false,
            overrides: Vec::new(),
        };
        let answer = TranscriptBlock::Paragraph {
            id: "m#answer".into(),
            content: "Here are the results.".into(),
            spans: Vec::new(),
        };
        for (rows, streaming, expected) in [
            (vec![preamble.clone()], true, vec!["m#opening"]),
            (
                vec![reasoning, preamble.clone(), tool("running")],
                true,
                vec!["m#opening"],
            ),
            (
                vec![preamble, tool("done"), answer],
                false,
                vec!["m#opening", "m#answer"],
            ),
        ] {
            let summary = super::worked_summary(&rows, "m#worked".into(), false, streaming);
            let visible = super::present_turn_rows("m", rows, summary, super::TurnLayout::Direct, false, streaming);
            let bubbles: Vec<_> = visible
                .iter()
                .filter(|row| !crate::transcript::is_bot_hidden_trace_block(row))
                .collect();
            assert_eq!(bubbles.len(), expected.len());
            for (index, (bubble, expected)) in bubbles.into_iter().zip(expected).enumerate() {
                let TranscriptBlock::UserMessage { id, blocks, .. } = bubble else {
                    panic!("expected a chat bubble");
                };
                assert_eq!(id, &format!("m#bot-bubble-{index}"));
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].id(), expected);
            }
        }
    }

    #[test]
    fn old_frame_tags_across_messages_make_one_strip_after_settled_prose() {
        use crate::markdown::TranscriptBlock;
        let chip = |message: &str, id: u64, name: &str| TranscriptBlock::DesignFrames {
            id: format!("{message}#ui-design-frames"),
            tags: vec![
                crate::frame_tag::FrameTag::from_spec(&serde_json::json!({
                    "component": "design_frame",
                    "frame": {"id": id, "name": name, "x": 30, "y": -25},
                }))
                .unwrap(),
            ],
        };
        let answer = |message: &str| TranscriptBlock::Paragraph {
            id: format!("{message}#reply"),
            content: "The desktop and mobile designs are ready.".into(),
            spans: Vec::new(),
        };
        let rows = vec![
            chip("first", 7, "Desktop"),
            chip("second", 8, "Mobile"),
            answer("third"),
        ];
        let live = super::present_turn_rows("first", rows.clone(), None, super::TurnLayout::Agent, false, true);
        assert!(
            !live
                .iter()
                .any(|row| matches!(row, TranscriptBlock::DesignFrames { .. }))
        );
        let mut settled = super::present_turn_rows("first", rows, None, super::TurnLayout::Agent, false, false);
        assert_eq!(settled.len(), 2);
        assert_eq!(settled[0].id(), "third#reply");
        assert!(
            matches!(&settled[1], TranscriptBlock::DesignFrames { id, tags }
            if id == "first#ui-design-frames" && tags.iter().map(|tag| tag.reference().id).eq([7, 8]))
        );

        let next = super::present_turn_rows(
            "fourth",
            vec![answer("fourth"), chip("fifth", 9, "Tablet")],
            None,
            super::TurnLayout::Agent,
            false,
            false,
        );
        settled.extend(next);
        assert_eq!(settled[3].id(), "fourth#ui-design-frames");
    }

    #[test]
    fn frame_links_prefer_final_prose_to_an_identical_trace_mention() {
        use crate::markdown::TranscriptBlock;

        let tag = crate::frame_tag::FrameTag::from_spec(&serde_json::json!({
            "component": "design_frame",
            "frame": {"id": 7, "name": "Desktop", "x": 30, "y": -25},
        }))
        .unwrap();
        let para = |id: &str, content: &str| TranscriptBlock::Paragraph {
            id: id.into(),
            content: content.into(),
            spans: Vec::new(),
        };
        let rows = vec![
            para("draft", "I will make Desktop."),
            TranscriptBlock::ToolGroup {
                id: "tool".into(),
                tools: vec![crate::markdown::ToolEntry {
                    name: "frame_create".into(),
                    ..Default::default()
                }],
                expanded: false,
                overrides: Vec::new(),
            },
            para("final", "You can open Desktop now."),
            TranscriptBlock::DesignFrames {
                id: "tag".into(),
                tags: vec![tag],
            },
        ];
        let finished = super::present_turn_rows("first", rows, None, super::TurnLayout::Agent, false, false);
        assert!(
            matches!(&finished[0], TranscriptBlock::Paragraph { spans, .. } if spans.is_empty())
        );
        assert!(
            matches!(&finished[2], TranscriptBlock::Paragraph { spans, .. }
            if spans.iter().any(|span| span.frame_link.is_some()))
        );
        assert!(
            !finished
                .iter()
                .any(|row| matches!(row, TranscriptBlock::DesignFrames { .. }))
        );
    }

    #[test]
    fn fold_turn_rows_keeps_the_reply_and_hides_the_steps() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        let done_tool = ToolEntry {
            tool_id: "t1".into(),
            name: "bash".into(),
            summary: "ls".into(),
            state: "done".into(),
            started_ms: Some(100),
            ended_ms: Some(200),
            images: Vec::new(),
            ..Default::default()
        };
        let rows = vec![
            TranscriptBlock::Reasoning {
                id: "m#reasoning0".into(),
                content: "thinking".into(),
                expanded: false,
            },
            TranscriptBlock::Paragraph {
                id: "m#t0".into(),
                content: "I'll pull the original reports behind those two figures, not just the reprints.".into(),
                spans: Vec::new(),
            },
            TranscriptBlock::ToolGroup {
                id: "m#tools0".into(),
                tools: vec![done_tool.clone()],
                expanded: false,
                overrides: Vec::new(),
            },
            TranscriptBlock::Reasoning {
                id: "m#reasoning1".into(),
                content: "evaluating".into(),
                expanded: false,
            },
            TranscriptBlock::Paragraph {
                id: "m#t1".into(),
                content: "Here are the figures from the original reports.".into(),
                spans: Vec::new(),
            },
        ];

        let summary_closed = super::worked_summary(&rows, "m#worked".into(), false, false).unwrap();
        let folded_closed = super::fold_turn_rows(rows.clone(), summary_closed, false, false);
        // Collapsed: the line, then only the answer. The narration between
        // steps folds with them.
        assert_eq!(folded_closed.len(), 2);
        assert!(
            matches!(&folded_closed[0], TranscriptBlock::TurnSummary { label, .. } if label == "1 tool call")
        );
        assert!(
            matches!(&folded_closed[1], TranscriptBlock::Paragraph { content, .. } if content == "Here are the figures from the original reports.")
        );

        let summary_open = super::worked_summary(&rows, "m#worked".into(), true, false).unwrap();
        let folded_open = super::fold_turn_rows(rows, summary_open, true, false);
        // Expanded: the line, then the trace in stream order with the
        // narration muted (same row id), then the answer as prose.
        assert_eq!(folded_open.len(), 6);
        assert!(
            matches!(&folded_open[0], TranscriptBlock::TurnSummary { label, .. } if label == "1 tool call")
        );
        assert!(matches!(&folded_open[1], TranscriptBlock::Reasoning { .. }));
        assert!(
            matches!(&folded_open[2], TranscriptBlock::Interim(inner) if matches!(inner.as_ref(), TranscriptBlock::Paragraph { content, .. } if content.starts_with("I'll pull")))
        );
        assert_eq!(folded_open[2].id(), "m#t0");
        assert!(matches!(&folded_open[3], TranscriptBlock::ToolGroup { .. }));
        assert!(matches!(&folded_open[4], TranscriptBlock::Reasoning { .. }));
        assert!(
            matches!(&folded_open[5], TranscriptBlock::Paragraph { content, .. } if content == "Here are the figures from the original reports.")
        );
    }

    #[test]
    fn approval_receipts_fold_into_live_and_completed_traces() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        use keel_proto::{Decision, Receipt};

        let receipt = |id: &str, decision| TranscriptBlock::ToolGroup {
            id: id.into(),
            tools: vec![ToolEntry {
                name: keel_proto::RECEIPT_TOOL.into(),
                state: if decision == Decision::Denied {
                    "error"
                } else {
                    "done"
                }
                .into(),
                summary: Receipt {
                    decision,
                    tool: None,
                    prompt: "Read tool output".into(),
                    answer: None,
                    choice: None,
                }
                .to_summary(),
                ..Default::default()
            }],
            expanded: false,
            overrides: Vec::new(),
        };
        let reply = TranscriptBlock::Paragraph {
            id: "reply".into(),
            content: "Here is what I found.".into(),
            spans: Vec::new(),
        };
        let rows = vec![
            TranscriptBlock::Reasoning {
                id: "work".into(),
                content: "Checking tool output".into(),
                expanded: false,
            },
            receipt("allowed", Decision::Allowed),
            receipt("always-allowed", Decision::AlwaysAllowed),
            reply.clone(),
            receipt("denied", Decision::Denied),
            receipt("answered", Decision::Answered),
        ];
        for (streaming, open, expected) in [
            (true, false, &["trace", "answered"][..]),
            (
                true,
                true,
                &[
                    "trace",
                    "work",
                    "allowed",
                    "always-allowed",
                    "reply",
                    "denied",
                    "answered",
                ][..],
            ),
            (false, false, &["trace", "reply", "answered"][..]),
            (
                false,
                true,
                &[
                    "trace",
                    "work",
                    "allowed",
                    "always-allowed",
                    "denied",
                    "reply",
                    "answered",
                ][..],
            ),
        ] {
            let summary = super::worked_summary(&rows, "trace".into(), open, streaming).unwrap();
            assert!(
                matches!(summary, TranscriptBlock::TurnSummary { live, .. } if live == streaming)
            );
            let folded = super::fold_turn_rows(rows.clone(), summary, open, streaming);
            let ids: Vec<_> = folded.iter().map(TranscriptBlock::id).collect();
            assert_eq!(ids, expected);
        }

        let rows = vec![reply, receipt("denied", Decision::Denied)];
        let summary = super::worked_summary(&rows, "trace".into(), false, false).unwrap();
        assert!(
            matches!(&summary, TranscriptBlock::TurnSummary { label, .. } if label == "1 step completed")
        );
        let folded = super::fold_turn_rows(rows, summary, false, false);
        assert_eq!(
            folded.iter().map(TranscriptBlock::id).collect::<Vec<_>>(),
            ["trace", "reply"]
        );
    }

    #[test]
    fn generated_diagrams_stay_visible_when_later_steps_are_folded() {
        use crate::markdown::{TranscriptBlock, parse_markdown_blocks};
        use crate::turn::{Step, push_rows};

        let diagram = |id: &str, mermaid: bool, source: &str| Step::Diagram {
            id: id.into(),
            flow: crate::flow::Flow {
                source: source.into(),
                mermaid,
            },
        };
        let mut rows = Vec::new();
        push_rows(
            "m",
            &[
                Step::Reasoning("Finding the flow".into()),
                diagram("mermaid", true, "flowchart TD\nA --> B"),
                diagram("legacy", false, "┌───┐\n│ A │\n└───┘"),
                Step::Reasoning("Preparing the answer".into()),
            ],
            &|_| false,
            &mut rows,
        );
        rows.splice(
            3..3,
            parse_markdown_blocks("m", "```mermaid\nflowchart TD\nB --> C\n```"),
        );
        rows.extend(parse_markdown_blocks("reply", "Here is the flow."));

        for (open, streaming, expected) in [
            (
                false,
                false,
                &["m#worked", "m#ui-mermaid", "m#ui-legacy", "reply#0"][..],
            ),
            (
                false,
                true,
                &["m#worked", "m#ui-mermaid", "m#ui-legacy"][..],
            ),
            (
                true,
                false,
                &[
                    "m#worked",
                    "m#reasoning0",
                    "m#ui-mermaid",
                    "m#ui-legacy",
                    "m#0",
                    "m#reasoning1",
                    "reply#0",
                ][..],
            ),
        ] {
            let summary = super::worked_summary(&rows, "m#worked".into(), open, streaming).unwrap();
            let folded = super::fold_turn_rows(rows.clone(), summary, open, streaming);
            assert_eq!(
                folded.iter().map(TranscriptBlock::id).collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn components_wait_while_turn_is_still_thinking_and_stay_after_reveal() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        use crate::turn::{Step, push_rows};

        let diagram = Step::Diagram {
            id: "diagram".into(),
            flow: crate::flow::Flow {
                source: "flowchart TD\nA --> B".into(),
                mermaid: true,
            },
        };
        let mut thinking_rows = Vec::new();
        push_rows(
            "m",
            &[Step::Reasoning("Mapping the loop".into()), diagram.clone()],
            &|_| false,
            &mut thinking_rows,
        );
        thinking_rows.push(crate::markdown::code_block(
            Some("mermaid".into()),
            "flowchart TD\nB --> C".into(),
            true,
        ));
        thinking_rows[2].set_id("m#fence".into());
        thinking_rows.push(TranscriptBlock::Rich {
            id: "m#ui-stats".into(),
            spec: Default::default(),
        });

        let ids =
            |rows: &[TranscriptBlock]| rows.iter().map(|r| r.id().to_string()).collect::<Vec<_>>();

        for open in [false, true] {
            let summary = super::worked_summary(&thinking_rows, "m#worked".into(), open, true);
            let projected = super::present_turn_rows(
                "m",
                thinking_rows.clone(),
                summary,
                super::TurnLayout::Agent,
                open,
                true,
            );
            let expected = if open {
                vec!["m#worked", "m#reasoning0"]
            } else {
                vec!["m#worked"]
            };
            assert_eq!(ids(&projected), expected);
        }

        // Sidechat fold also holds components while still thinking.
        let summary = super::worked_summary(&thinking_rows, "m#worked".into(), false, true).unwrap();
        let folded = super::fold_turn_rows(thinking_rows.clone(), summary, false, true);
        assert_eq!(ids(&folded), ["m#worked"]);

        // Once reply prose starts ("Writing"), components reveal with it.
        let mut writing_rows = thinking_rows.clone();
        writing_rows.push(TranscriptBlock::Paragraph {
            id: "m#t0".into(),
            content: "Here is how the loop works.".into(),
            spans: Vec::new(),
        });
        let summary = super::worked_summary(&writing_rows, "m#worked".into(), false, true);
        let projected = super::present_turn_rows(
            "m",
            writing_rows.clone(),
            summary,
            super::TurnLayout::Agent,
            false,
            true,
        );
        assert_eq!(
            ids(&projected),
            ["m#worked", "m#ui-diagram", "m#fence", "m#ui-stats", "m#t0"]
        );

        // If another tool runs after reveal, already-shown components stay put.
        let mut later_tool_rows = writing_rows;
        later_tool_rows.push(TranscriptBlock::ToolGroup {
            id: "m#tools1".into(),
            tools: vec![ToolEntry {
                tool_id: "t1".into(),
                name: "bash".into(),
                state: "running".into(),
                ..Default::default()
            }],
            expanded: false,
            overrides: Vec::new(),
        });
        let shown = ["m#ui-diagram", "m#fence", "m#ui-stats"]
            .into_iter()
            .map(String::from)
            .collect();
        let summary = super::worked_summary(&later_tool_rows, "m#worked".into(), false, true);
        let projected = super::present_turn_rows_keeping(
            "m",
            later_tool_rows,
            summary,
            super::TurnLayout::Agent,
            false,
            true,
            &shown,
        );
        assert_eq!(
            ids(&projected),
            ["m#worked", "m#ui-diagram", "m#fence", "m#ui-stats", "m#t0"]
        );

        // When the turn settles without prose, components appear cleanly.
        let summary = super::worked_summary(&thinking_rows, "m#worked".into(), false, false);
        let settled = super::present_turn_rows(
            "m",
            thinking_rows,
            summary,
            super::TurnLayout::Agent,
            false,
            false,
        );
        assert_eq!(
            ids(&settled),
            ["m#worked", "m#ui-diagram", "m#fence", "m#ui-stats"]
        );
    }

    #[test]
    fn narration_folds_once_a_step_follows_it() {
        use crate::markdown::{ToolEntry, TranscriptBlock};
        let tool = |id: &str, state: &str| TranscriptBlock::ToolGroup {
            id: format!("m#tools{id}"),
            tools: vec![ToolEntry {
                tool_id: id.into(),
                name: "bash".into(),
                summary: "ls".into(),
                state: state.into(),
                ..Default::default()
            }],
            expanded: false,
            overrides: Vec::new(),
        };
        let para = |id: &str, text: &str| TranscriptBlock::Paragraph {
            id: id.into(),
            content: text.into(),
            spans: Vec::new(),
        };
        let code = TranscriptBlock::Code {
            id: "m#code".into(),
            language: None,
            content: "x".into(),
            line_count: 1,
            spans: Default::default(),
            closed: true,
            run: None,
        };
        // Streaming: text before the first step, text and code between
        // steps, and the trailing sentence still being written.
        let rows = vec![
            para("m#t0", "I'll find the docs."),
            tool("0", "done"),
            para("m#t1", "Found the design docs, reading those next."),
            code,
            tool("1", "done"),
            para("m#t2", "Here's the flow"),
        ];
        let ids =
            |rows: &[TranscriptBlock]| rows.iter().map(|r| r.id().to_string()).collect::<Vec<_>>();
        let closed = super::fold_turn_rows(
            rows.clone(),
            super::worked_summary(&rows, "m#worked".into(), false, true).unwrap(),
            false,
            true,
        );
        assert_eq!(ids(&closed), ["m#worked"]);
        let open = super::fold_turn_rows(
            rows.clone(),
            super::worked_summary(&rows, "m#worked".into(), true, true).unwrap(),
            true,
            true,
        );
        assert_eq!(
            ids(&open),
            [
                "m#worked", "m#t0", "m#tools0", "m#t1", "m#code", "m#tools1", "m#t2"
            ]
        );
        assert!(matches!(&open[1], TranscriptBlock::Interim(_)));
        assert!(
            matches!(&open[4], TranscriptBlock::Code { .. }),
            "code stays a code block"
        );
        assert!(
            matches!(&open[6], TranscriptBlock::Interim(_)),
            "trailing live text is provisional narration"
        );

        // No more tools arrive: settling reveals the answer, without losing it.
        let settled = super::fold_turn_rows(
            rows.clone(),
            super::worked_summary(&rows, "m#worked".into(), false, false).unwrap(),
            false,
            false,
        );
        assert_eq!(ids(&settled), ["m#worked", "m#t2"]);

        // A new step starts after it: the sentence joins the trace, same row.
        let mut rows = rows;
        rows.push(tool("2", "running"));
        let closed = super::fold_turn_rows(
            rows.clone(),
            super::worked_summary(&rows, "m#worked".into(), false, true).unwrap(),
            false,
            true,
        );
        assert_eq!(ids(&closed), ["m#worked"]);
        let open = super::fold_turn_rows(
            rows.clone(),
            super::worked_summary(&rows, "m#worked".into(), true, true).unwrap(),
            true,
            true,
        );
        assert!(matches!(&open[6], TranscriptBlock::Interim(_)));
        assert_eq!(open[6].id(), "m#t2");

        // Cards keep their place outside the fold.
        let mut rows = rows;
        rows.insert(
            2,
            TranscriptBlock::Document {
                id: "m#ui-document".into(),
                document: crate::file_changes::Document {
                    path: "index.html".into(),
                    kind: "HTML",
                    bytes: 42,
                },
            },
        );
        let closed = super::fold_turn_rows(
            rows.clone(),
            super::worked_summary(&rows, "m#worked".into(), false, true).unwrap(),
            false,
            true,
        );
        assert_eq!(ids(&closed), ["m#worked", "m#ui-document"]);
    }

    #[test]
    fn live_narration_never_escapes_the_trace_between_steps() {
        use crate::markdown::TranscriptBlock;
        let prose = |id: &str, text: &str| TranscriptBlock::Paragraph {
            id: id.into(),
            content: text.into(),
            spans: Vec::new(),
        };
        let mut rows = vec![prose("m#intro", "I'll look up the logic.")];
        // A text-only response still streams normally before there is a trace.
        assert!(super::worked_summary(&rows, "m#worked".into(), false, true).is_none());
        rows.push(TranscriptBlock::Reasoning {
            id: "m#thinking".into(),
            content: "Checking the code".into(),
            expanded: false,
        });
        let fold = |rows: Vec<TranscriptBlock>, streaming| {
            let summary =
                super::worked_summary(&rows, "m#worked".into(), false, streaming).unwrap();
            super::fold_turn_rows(rows, summary, false, streaming)
        };
        assert_eq!(
            fold(rows.clone(), true).len(),
            1,
            "first step hides the introduction immediately"
        );
        for text in ["I'll", "I'll look up", "I'll look up the next file."] {
            let mut tick = rows.clone();
            tick.push(prose("m#next", text));
            let visible = fold(tick, true);
            assert_eq!(
                visible.len(),
                1,
                "each partial text update stays inside the trace"
            );
            assert!(matches!(
                &visible[0],
                TranscriptBlock::TurnSummary { live: true, .. }
            ));
        }
        rows.push(prose("m#answer", "Here is the final answer."));
        let settled = fold(rows, false);
        assert_eq!(settled.len(), 2);
        assert_eq!(settled[1].id(), "m#answer");
    }

    #[test]
    fn regular_stream_shows_short_text_before_and_after_work_and_freezes_on_stop() {
        use super::{TranscriptBlock, TurnLayout, present_turn_rows, retain_published_reply};
        let para = |id: &str, text: &str| TranscriptBlock::Paragraph {
            id: id.into(), content: text.into(), spans: vec![],
        };
        let intro = para("intro", "Hi");
        let first = present_turn_rows("m", vec![intro.clone()], None, TurnLayout::Agent, false, true);
        assert_eq!(first, [intro.clone()]);
        let work = TranscriptBlock::Reasoning {
            id: "work".into(), content: "private".into(), expanded: false,
        };
        let project = |open, live| {
            let rows = vec![intro.clone(), work.clone(), para("reply", "First")];
            let summary = super::worked_summary(&rows, "summary".into(), open, live);
            present_turn_rows("m", rows, summary, TurnLayout::Agent, open, live)
        };
        for open in [true, false] {
            let live = project(open, true);
            let saved: Vec<_> = live.into_iter().filter(super::is_reply_content).collect();
            assert_eq!(saved, [intro.clone(), para("reply", "First")]);
            let mut late = project(open, false);
            late.pop();
            late.push(para("reply", "First plus late text"));
            late.push(TranscriptBlock::Rich { id: "late".into(), spec: Default::default() });
            retain_published_reply(&mut late, &saved);
            assert_eq!(late, project(open, false));
            retain_published_reply(&mut late, &[]);
            assert!(!late.iter().any(super::is_reply_content));
        }
    }

    #[test]
    fn regular_callouts_stream_in_order_and_bot_callouts_wait() {
        use crate::callout::{Callout, Kind};
        use crate::markdown::TranscriptBlock;

        let callout = |id: &str, kind| TranscriptBlock::Callout {
            id: id.into(),
            callout: Callout {
                kind,
                text: id.into(),
            },
        };
        let rows = vec![
            callout("first#warning", Kind::Warning),
            TranscriptBlock::Paragraph {
                id: "second#answer".into(),
                content: "The guide is ready.".into(),
                spans: Vec::new(),
            },
            callout("second#note", Kind::Note),
        ];
        for layout in [super::TurnLayout::Agent, super::TurnLayout::Direct] {
            let present = |streaming| {
                super::present_turn_rows("first", rows.clone(), None, layout, false, streaming)
            };
            if layout == super::TurnLayout::Agent {
                assert_eq!(present(true), present(false));
                assert_eq!(present(true)[0].id(), "first#warning");
                continue;
            }
            assert!(
                !present(true)
                    .iter()
                    .any(|row| matches!(row, TranscriptBlock::Callout { .. }))
            );
            let settled = present(false);
            assert_eq!(settled.len(), 3);
            assert_eq!(settled[1].id(), "first#warning");
            assert_eq!(settled[2].id(), "second#note");
        }
    }

    #[test]
    fn regular_callouts_keep_their_stream_position_before_file_cards() {
        use crate::file_changes::FileChanges;
        use crate::markdown::{ToolEntry, TranscriptBlock};
        let done_tool = ToolEntry {
            tool_id: "t1".into(),
            name: "edit".into(),
            summary: "edit foo.rs".into(),
            state: "done".into(),
            started_ms: Some(100),
            ended_ms: Some(200),
            ..Default::default()
        };
        let file_card = FileChanges::from_spec(&serde_json::json!({
            "component": "files",
            "root": "/w",
            "more": 0,
            "files": [{"path": "src/foo.rs", "status": "M"}]
        }))
        .unwrap();

        let mut rows = vec![
            TranscriptBlock::ToolGroup {
                id: "m#tools0".into(),
                tools: vec![done_tool],
                expanded: false,
                overrides: Vec::new(),
            },
            TranscriptBlock::FileChanges {
                id: "m#ui-files".into(),
                card: file_card,
                expanded: false,
            },
            TranscriptBlock::Paragraph {
                id: "m#t1".into(),
                content: "Done editing foo.rs.".into(),
                spans: Vec::new(),
            },
        ];

        rows.insert(
            0,
            TranscriptBlock::Callout {
                id: "m#warning".into(),
                callout: crate::callout::Callout {
                    kind: crate::callout::Kind::Warning,
                    text: "Back up your settings before restarting.".into(),
                },
            },
        );
        let file_changes = super::take_file_changes(&mut rows, true);
        let summary = super::worked_summary(&rows, "m#worked".into(), false, false);
        rows.extend(super::document_rows(file_changes));
        rows = super::present_turn_rows("m", rows, summary, super::TurnLayout::Agent, false, false);

        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].id(), "m#warning");
        assert!(matches!(&rows[1], TranscriptBlock::TurnSummary { .. }));
        assert!(
            matches!(&rows[2], TranscriptBlock::Paragraph { content, .. } if content == "Done editing foo.rs.")
        );
        assert!(matches!(&rows[3], TranscriptBlock::FileChanges { expanded, .. } if !expanded));
    }

    #[test]
    fn file_changes_wait_for_the_latest_turn_to_finish() {
        use super::{ChatStatus, TranscriptBlock, file_changes_ready, take_file_changes};
        let card = crate::file_changes::FileChanges::from_spec(&serde_json::json!({
            "component": "files",
            "files": [{"path": "src/foo.rs", "status": "M"}]
        }))
        .unwrap();
        let rows = vec![
            TranscriptBlock::FileChanges {
                id: "m#ui-files".into(),
                card,
                expanded: false,
            },
            TranscriptBlock::Paragraph {
                id: "m#t1".into(),
                content: "Edited foo.rs.".into(),
                spans: Vec::new(),
            },
        ];
        for (last_turn, status, dev_live, expected) in [
            (true, ChatStatus::Running, false, false),
            (true, ChatStatus::AwaitingInput, false, false),
            (true, ChatStatus::Idle, false, true),
            (true, ChatStatus::Aborted, false, true),
            (true, ChatStatus::Idle, true, false),
            (false, ChatStatus::Running, false, true),
        ] {
            let show = file_changes_ready(last_turn, Some(status), dev_live);
            assert_eq!(show, expected, "{status:?}, last turn: {last_turn}");
            let mut rows = rows.clone();
            let cards = take_file_changes(&mut rows, show);
            assert_eq!(cards.len(), usize::from(expected));
            assert!(matches!(
                rows.as_slice(),
                [TranscriptBlock::Paragraph { .. }]
            ));
        }
    }

    #[test]
    fn direct_documents_are_explicit_available_and_in_the_dm_workspace() {
        use crate::file_changes::FileChanges;
        use crate::markdown::TranscriptBlock;
        use serde_json::json;

        let fixture = std::env::temp_dir().join(format!("keel-dm-docs-{}", uuid::Uuid::new_v4()));
        let cwd = fixture.join("chat");
        std::fs::create_dir_all(&cwd).unwrap();
        let outside = fixture.join("other.pdf");
        for path in [cwd.join("guide.pdf"), cwd.join("preview.html"), outside.clone()] {
            std::fs::write(path, b"test fixture").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, cwd.join("escape.pdf")).unwrap();

        let card = |component: &str, paths: Vec<serde_json::Value>| {
            TranscriptBlock::FileChanges {
                id: format!("m#ui-{component}"),
                card: FileChanges::from_spec(&json!({
                    "component": component, "root": cwd, "files": paths
                }))
                .unwrap(),
                expanded: false,
            }
        };
        let output = super::direct_document_rows(
            vec![
                card("documents", vec![json!({"path": "guide.pdf"})]),
                card("documents", vec![json!({"path": "preview.html"})]),
                card("documents", vec![json!({"path": "guide.pdf"})]),
                card("files", vec![json!({"path": "guide.pdf", "status": "M"})]),
                card("documents", vec![json!({"path": outside})]),
                card("documents", vec![json!({"path": "escape.pdf"})]),
                card("documents", vec![json!({"path": "missing.pdf"})]),
            ],
            cwd.to_str(),
        );
        let root = cwd.canonicalize().unwrap();
        assert!(matches!(
            output.as_slice(),
            [TranscriptBlock::Document { document: pdf, .. }, TranscriptBlock::Document { document: html, .. }]
                if pdf.path == root.join("guide.pdf").to_string_lossy()
                    && html.path == root.join("preview.html").to_string_lossy()
        ));
        std::fs::remove_dir_all(&fixture).unwrap();
    }

    #[test]
    fn file_changes_defaults_to_collapsed() {
        use crate::file_changes::FileChanges;
        use crate::markdown::TranscriptBlock;
        let file_card = FileChanges::from_spec(&serde_json::json!({
            "component": "files",
            "root": "/w",
            "more": 0,
            "files": [{"path": "src/foo.rs", "status": "M"}]
        }))
        .unwrap();

        let block = TranscriptBlock::FileChanges {
            id: "m#files".into(),
            card: file_card,
            expanded: false,
        };

        if let TranscriptBlock::FileChanges { expanded, .. } = block {
            assert!(!expanded, "FileChanges component must default to collapsed");
        } else {
            panic!("expected FileChanges");
        }
    }
}

#[cfg(test)]
mod refs_tests {
    use super::*;

    #[test]
    fn bot_reply_quotes_context_without_quoting_the_new_message() {
        let reply = ReplyDraft {
            author: "Scout".into(),
            excerpt: "First line\n\nSecond line".into(),
            bot_id: None,
        };
        assert_eq!(
            reply.with_message("Can you expand on that?"),
            "> Replying to Scout\n>\n> First line\n> \n> Second line\n\nCan you expand on that?"
        );
    }

    #[test]
    fn picked_refs_follow_the_text_one_per_line() {
        let issue = gitlab::Issue {
            iid: 33,
            title: "Feature [MFA] Login".into(),
            state: "opened".into(),
            labels: Vec::new(),
            author: String::new(),
            comments: 0,
            updated_at: String::new(),
            web_url: "https://gl/x/-/issues/33".into(),
        };
        let refs = [
            MentionItem::Path("src/a.json".into()),
            MentionItem::Issue(issue),
        ];
        assert_eq!(
            with_refs("fix it", &refs),
            "fix it\n\n@src/a.json\n[#33 Feature MFA Login](https://gl/x/-/issues/33)"
        );
        assert_eq!(with_refs("", &refs[..1]), "@src/a.json");
        assert_eq!(with_refs("just text", &[]), "just text");
        // A command leads, whatever the order it was picked in.
        let command = MentionItem::Command(SlashCommand {
            name: "brandkit".into(),
            insert: "/brandkit".into(),
            description: String::new(),
            skill: true,
            project: true,
        });
        assert_eq!(
            with_refs("make a logo", &[refs[0].clone(), command.clone()]),
            "/brandkit make a logo\n\n@src/a.json"
        );
        assert_eq!(with_refs("", &[command]), "/brandkit");
    }

    #[test]
    fn first_teammate_send_uses_the_displayed_native_model_only_for_an_unset_dm() {
        let mut chat = ChatItem::test("pare", "", "Pare", ChatStatus::Idle, 0, 0);
        chat.harness = "keel".into();
        let options = |chat: &ChatItem, dm, harness: &str, external, model: &str| {
            initial_dm_options(chat, dm, harness, external, model, "high")
        };
        assert_eq!(
            options(&chat, true, "keel", false, "gemini/helium"),
            Some(serde_json::json!({
                "chat_id": "pare", "model": "gemini/helium", "reasoning": "high"
            }))
        );
        assert!(options(&chat, false, "keel", false, "other").is_none());
        assert!(options(&chat, true, "mock", false, "other").is_none());
        assert!(options(&chat, true, "keel", true, "other").is_none());
        assert!(options(&chat, true, "keel", false, "").is_none());
        chat.model = "saved".into();
        assert!(options(&chat, true, "keel", false, "other").is_none());
    }

    #[test]
    fn a_picked_bot_appends_its_name_and_routes_the_send() {
        let bot = keel_proto::bots::Bot {
            id: "scout".into(),
            builtin: false,
            name: "Scout".into(),
            tagline: "Finds things".into(),
            system_prompt: String::new(),
            anti_jobs: Vec::new(),
            chat_id: None,
            appearance: keel_proto::bots::BotAppearance::default(),
            avatar: None,
            created_at: 0,
        };
        let refs = [MentionItem::Bot(bot.clone())];
        assert_eq!(with_refs("look here", &refs), "look here @Scout");
        assert_eq!(with_refs("", &refs), "@Scout");
        assert_eq!(with_refs("@scout look here", &refs), "@scout look here");
        assert_eq!(refs[0].key(), "bot:scout");

        let rivet = keel_proto::bots::Bot {
            id: "rivet".into(),
            builtin: false,
            name: "Rivet".into(),
            tagline: "Builds things".into(),
            system_prompt: String::new(),
            anti_jobs: Vec::new(),
            chat_id: None,
            appearance: keel_proto::bots::BotAppearance::default(),
            avatar: None,
            created_at: 0,
        };
        let multi = [
            MentionItem::Bot(bot.clone()),
            MentionItem::Bot(rivet.clone()),
        ];
        assert_eq!(with_refs("audit this", &multi), "audit this @Scout @Rivet");
        assert_eq!(with_refs("@Scout audit", &multi), "@Scout audit @Rivet");

        let mut store = keel_proto::bots::BotsStore::default();
        store.bots.push(bot);
        store.bots.push(rivet);
        assert_eq!(
            send_target("@Scout look here", &store, None).as_deref(),
            Some("scout")
        );
        assert_eq!(send_target("can you say hi to @Scout", &store, None), None);
        assert_eq!(send_target("ask @Scout to look", &store, None), None);
        // The engine fans out to multiple directly addressed bots.
        assert_eq!(send_target("@Scout @Rivet audit this", &store, None), None);
        assert_eq!(
            send_target("`@Scout` is code", &store, None).as_deref(),
            None
        );
        assert_eq!(send_target("no bot here", &store, None).as_deref(), None);
        assert_eq!(
            send_target("Can you expand?", &store, Some("scout")).as_deref(),
            Some("scout")
        );
        assert_eq!(
            send_target("@Rivet, can you expand?", &store, Some("scout")).as_deref(),
            Some("rivet")
        );
        assert_eq!(
            send_target("@Scout @Rivet audit this", &store, Some("scout")),
            None
        );
    }
}

impl KeelWindow {
    fn close_diagram_menu_from_pointer(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.diagram_menu.take() else { return; };
        if self.reduced() || self.menus_cut {
            self.diagram_menu_exit = None;
            cx.notify();
            return;
        }
        self.diagram_menu_exit_gen = self.diagram_menu_exit_gen.wrapping_add(1);
        let seq = self.diagram_menu_exit_gen;
        self.diagram_menu_exit = Some((row, seq));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::motion::POPOVER_OUT).await;
            let _ = this.update(cx, |this, cx| {
                if this.diagram_menu_exit.as_ref().is_some_and(|(_, n)| *n == seq) {
                    this.diagram_menu_exit = None;
                    cx.notify();
                }
            });
        }).detach();
        cx.notify();
    }

    fn open_lightbox(&mut self, lightbox: Lightbox, cx: &mut Context<Self>) {
        self.diagram_menu = None;
        self.diagram_menu_exit = None;
        self.diagram_menu_keyboard = false;
        self.lightbox = Some(lightbox);
        self.lightbox_fx
            .set(true, std::time::Instant::now(), self.reduced());
        cx.notify();
    }

    /// Start the overlay's exit; false when none is open.
    fn close_lightbox(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.lightbox_fx.shown() {
            return false;
        }
        self.diagram_menu = None;
        self.diagram_menu_exit = None;
        self.diagram_menu_keyboard = false;
        self.lightbox_fx
            .set(false, std::time::Instant::now(), self.reduced());
        cx.notify();
        true
    }

    /// Close the overlay immediately without animation delay.
    pub(super) fn close_lightbox_instant(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.lightbox_fx.shown() && self.lightbox.is_none() {
            return false;
        }
        self.diagram_menu = None;
        self.diagram_menu_exit = None;
        self.diagram_menu_keyboard = false;
        self.lightbox = None;
        self.lightbox_fx.cut();
        cx.notify();
        true
    }

    pub(super) fn open_image_gallery(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let mut items: Vec<std::path::PathBuf> = Vec::with_capacity(paths.len());
        let mut mapped_index = 0usize;
        for (ix, path) in paths.into_iter().enumerate() {
            if let Some(pos) = items.iter().position(|p| p == &path) {
                if ix == index {
                    mapped_index = pos;
                }
            } else {
                if ix == index {
                    mapped_index = items.len();
                }
                items.push(path);
            }
        }
        if items.is_empty() {
            return;
        }
        let clamped = mapped_index.min(items.len().saturating_sub(1));
        self.open_lightbox(
            Lightbox::Images {
                items,
                index: clamped,
                nav_gen: 0,
                nav_dir: 0,
            },
            cx,
        );
    }

    pub(super) fn lightbox_step_from_key(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let handled = self.lightbox_step(delta, cx);
        if handled && let Some(Lightbox::Images { nav_dir, .. }) = &mut self.lightbox {
            *nav_dir = 0;
        }
        handled
    }

    pub(super) fn lightbox_step(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(Lightbox::Images {
            items,
            index,
            nav_gen,
            nav_dir,
        }) = &mut self.lightbox
        else {
            return false;
        };
        if items.len() <= 1 {
            return false;
        }
        let next = (*index as isize + delta).clamp(0, items.len() as isize - 1) as usize;
        if next != *index {
            *nav_dir = if next > *index { 1 } else { -1 };
            *index = next;
            *nav_gen = nav_gen.wrapping_add(1).max(1);
            cx.notify();
        }
        true
    }

    pub(super) fn lightbox_select(&mut self, target: usize, cx: &mut Context<Self>) {
        let Some(Lightbox::Images {
            items,
            index,
            nav_gen,
            nav_dir,
        }) = &mut self.lightbox
        else {
            return;
        };
        if target >= items.len() || target == *index {
            return;
        }
        *nav_dir = if target > *index { 1 } else { -1 };
        *index = target;
        *nav_gen = nav_gen.wrapping_add(1).max(1);
        cx.notify();
    }

    /// Resolve an image path (possibly relative or basename of a chat screenshot)
    /// against workspace roots and known screenshots in this chat.
    pub(super) fn resolve_image_path(&self, raw: &str) -> std::path::PathBuf {
        let roots = self.file_roots();
        let (dir_hints, known_images) = self.chat_image_context(&[]);
        resolve_image_candidate(raw, &roots, &dir_hints, &known_images)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(raw))
    }

    /// Open a clicked inline image chip or link in the modal, including sibling
    /// images from the same reply gallery when present.
    pub(super) fn open_inline_image(&mut self, raw: &str, cx: &mut Context<Self>) {
        let resolved = self.resolve_image_path(raw);
        let resolved_str = resolved.to_string_lossy();
        for item in self.transcript.items.iter() {
            if let TranscriptBlock::Shots { id, paths } = &item.block
                && !id.contains("#tools")
                && let Some(ix) = paths.iter().position(|p| {
                    p == resolved_str.as_ref() || p == raw || self.resolve_image_path(p) == resolved
                })
            {
                let gallery: Vec<std::path::PathBuf> =
                    paths.iter().map(|p| self.resolve_image_path(p)).collect();
                self.open_image_gallery(gallery, ix, cx);
                return;
            }
        }
        self.open_lightbox(Lightbox::single_image(resolved), cx);
    }

    fn chat_image_context(&self, extra_turn: &[String]) -> (Vec<String>, Vec<String>) {
        let mut dir_hints: Vec<String> = Vec::new();
        let mut known_images: Vec<String> = Vec::new();
        let mut push_dir = |d: String| {
            let d = d.trim().trim_end_matches('/').to_string();
            if !d.is_empty() && !dir_hints.contains(&d) {
                dir_hints.push(d);
            }
        };
        for id in &self.msg_order {
            let Some(entry) = self.messages.get(id) else {
                continue;
            };
            for step in &entry.steps {
                if let crate::turn::Step::Tools(tools) = step {
                    for tool in tools {
                        for img in &tool.images {
                            if !known_images.contains(img) {
                                known_images.push(img.clone());
                            }
                            if let Some(parent) = std::path::Path::new(img).parent() {
                                push_dir(parent.to_string_lossy().into_owned());
                            }
                        }
                        if let Some(diff) = &tool.diff
                            && let Some(parent) = std::path::Path::new(&diff.path).parent()
                        {
                            push_dir(parent.to_string_lossy().into_owned());
                        }
                    }
                }
            }
            if extra_turn.is_empty() || extra_turn.contains(id) {
                for tok in entry.blocks.full_text.split_whitespace() {
                    let tok = tok.trim_matches(|c: char| {
                        matches!(
                            c,
                            '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';'
                        )
                    });
                    let tok = tok.trim_end_matches(['.', ':', '!', '?']);
                    if tok.contains('/') && !tok.contains("://") {
                        if let Some(parent) = std::path::Path::new(tok).parent() {
                            push_dir(parent.to_string_lossy().into_owned());
                        }
                        if !is_image_path(std::path::Path::new(tok)) {
                            push_dir(tok.to_string());
                        }
                    }
                }
            }
        }
        (dir_hints, known_images)
    }

    /// Resolve relative image paths in reply `Shots` blocks and synthesize inline
    /// image squares for reply prose/lists that reference real local image files.
    fn resolve_reply_images(&self, turn: &[String], rows: &mut Vec<TranscriptBlock>, teammate: bool) {
        let roots = self.file_roots();
        let (dir_hints, known_images) = self.chat_image_context(turn);
        let mut shown: HashSet<String> = HashSet::new();
        let mut turn_written_images: Vec<String> = Vec::new();
        for id in turn {
            if let Some(entry) = self.messages.get(id) {
                for step in &entry.steps {
                    if let crate::turn::Step::Tools(tools) = step {
                        for tool in tools {
                            if let Some(diff) = &tool.diff
                                && let Some(resolved) = resolve_image_candidate(
                                    &diff.path,
                                    &roots,
                                    &dir_hints,
                                    &known_images,
                                )
                                && std::path::Path::new(&resolved).is_file()
                                && !turn_written_images.contains(&resolved)
                            {
                                turn_written_images.push(resolved);
                            }
                        }
                    }
                }
            }
        }

        let mut had_deleted_shot = false;
        for row in rows.iter_mut() {
            if let TranscriptBlock::Shots { id, paths } = row
                && !id.contains("#tools")
            {
                let mut resolved_paths = Vec::with_capacity(paths.len());
                for p in paths.iter() {
                    let Some(resolved) =
                        resolve_image_candidate(p, &roots, &dir_hints, &known_images)
                    else {
                        had_deleted_shot = true;
                        continue;
                    };
                    if !std::path::Path::new(&resolved).is_file() {
                        had_deleted_shot = true;
                        continue;
                    }
                    if !resolved_paths.contains(&resolved) {
                        shown.insert(resolved.clone());
                        resolved_paths.push(resolved);
                    }
                }
                if !teammate && resolved_paths.is_empty() && had_deleted_shot {
                    for p in &turn_written_images {
                        if !resolved_paths.contains(p) {
                            shown.insert(p.clone());
                            resolved_paths.push(p.clone());
                        }
                    }
                }
                *paths = resolved_paths;
            }
        }
        rows.retain(|row| match row {
            TranscriptBlock::Shots { id, paths } if !id.contains("#tools") => !paths.is_empty(),
            _ => true,
        });

        let reply_start = rows.iter().rposition(is_step_row).map_or(0, |ix| ix + 1);
        let mut out: Vec<TranscriptBlock> = Vec::with_capacity(rows.len() + 2);
        for (ix, row) in rows.drain(..).enumerate() {
            let block_id = row.id().to_string();
            let extra = if !teammate && ix >= reply_start {
                extract_block_image_paths(&row, &roots, &dir_hints, &known_images, &mut shown)
            } else {
                Vec::new()
            };
            if let TranscriptBlock::Shots { id, paths } = row {
                if !id.contains("#tools")
                    && let Some(TranscriptBlock::Shots {
                        id: prev_id,
                        paths: prev_paths,
                    }) = out.last_mut()
                    && !prev_id.contains("#tools")
                {
                    for p in paths {
                        if !prev_paths.contains(&p) {
                            prev_paths.push(p);
                        }
                    }
                } else {
                    out.push(TranscriptBlock::Shots { id, paths });
                }
            } else {
                out.push(row);
            }
            if !extra.is_empty() {
                if let Some(TranscriptBlock::Shots {
                    id: prev_id,
                    paths: prev_paths,
                }) = out.last_mut()
                    && !prev_id.contains("#tools")
                {
                    for p in extra {
                        if !prev_paths.contains(&p) {
                            prev_paths.push(p);
                        }
                    }
                } else {
                    out.push(TranscriptBlock::Shots {
                        id: format!("{block_id}#shots"),
                        paths: extra,
                    });
                }
            }
        }
        *rows = out;
    }
}

/// What the full-window overlay shows.
#[derive(Clone)]
enum Lightbox {
    Images {
        items: Vec<std::path::PathBuf>,
        index: usize,
        nav_gen: u64,
        nav_dir: i8,
    },
    /// A `mermaid` fence, to pan and zoom. `row_id` keys its "Copied" states.
    Diagram {
        row_id: String,
        source: String,
        view: crate::mermaid_viewer::SharedViewport,
    },
    /// A scrollable full output viewer for truncated tool/code blocks.
    Output {
        title: Option<String>,
        content: String,
        error: bool,
    },
}

impl Lightbox {
    /// Cut the old fade and decorative image swap on either effective motion edge.
    /// An already dismissed viewer only held its payload for the tail's paint.
    fn settle_motion(
        viewer: &mut Option<Self>,
        presence: &mut crate::motion::Presence,
        now: std::time::Instant,
    ) {
        let shown = presence.shown();
        presence.set(shown, now, true);
        if !shown {
            *viewer = None;
        } else if let Some(Self::Images { nav_dir, .. }) = viewer {
            *nav_dir = 0;
        }
    }

    pub(super) fn single_image(path: std::path::PathBuf) -> Self {
        Self::Images {
            items: vec![path],
            index: 0,
            nav_gen: 0,
            nav_dir: 0,
        }
    }
}

#[cfg(test)]
mod lightbox_motion_tests {
    use super::Lightbox;
    use crate::motion::{Look, Presence};
    use std::time::{Duration, Instant};

    #[test]
    fn settling_open_lightbox_keeps_the_photo_and_ends_pending_motion() {
        let now = Instant::now();
        let mut presence = Presence::hidden();
        presence.set(true, now, false);
        let mut viewer = Some(Lightbox::Images {
            items: vec!["first.png".into(), "second.png".into()],
            index: 1,
            nav_gen: 8,
            nav_dir: -1,
        });
        let mid = now + Duration::from_millis(25);
        assert!(presence.animating(mid));
        Lightbox::settle_motion(&mut viewer, &mut presence, mid);
        assert_eq!(presence.look_at(mid), Look::REST);
        presence.set(true, mid, false);
        assert!(presence.mounted(mid));
        assert!(!presence.animating(mid));
        let Some(Lightbox::Images { items, index, nav_gen, nav_dir }) = viewer else {
            panic!("open gallery must remain open");
        };
        assert_eq!((index, nav_gen, nav_dir), (1, 8, 0));
        assert_eq!(items[index], std::path::Path::new("second.png"));
    }

    #[test]
    fn a_closed_lightbox_cannot_remount_when_normal_motion_returns() {
        let now = Instant::now();
        let mut presence = Presence::hidden();
        presence.set(true, now, true);
        presence.set(false, now, false);
        let mut viewer = Some(Lightbox::single_image("previous.png".into()));
        let mid = now + Duration::from_millis(25);
        assert!(presence.leaving(mid));
        Lightbox::settle_motion(&mut viewer, &mut presence, mid);
        presence.set(false, mid, false);
        assert!(viewer.is_none());
        assert!(!presence.mounted(mid));
    }

    #[test]
    fn settling_open_diagram_keeps_the_same_live_viewport() {
        let now = Instant::now();
        let mut presence = Presence::hidden();
        presence.set(true, now, false);
        let view: crate::mermaid_viewer::SharedViewport = Default::default();
        view.borrow_mut().zoom = 2.;
        let mut viewer = Some(Lightbox::Diagram {
            row_id: "row".into(),
            source: "diagram".into(),
            view: view.clone(),
        });
        Lightbox::settle_motion(&mut viewer, &mut presence, now);
        let Some(Lightbox::Diagram { row_id, view: kept, .. }) = viewer else {
            panic!("open diagram must remain open");
        };
        assert_eq!(row_id, "row");
        assert!(std::rc::Rc::ptr_eq(&kept, &view));
        assert_eq!(kept.borrow().zoom, 2.);
    }
}

fn is_any_image_path(path: &std::path::Path) -> bool {
    matches!(
        crate::files::FileKind::of(path),
        crate::files::FileKind::Image | crate::files::FileKind::Svg
    )
}

/// Skip synthesizing a separate SVG thumbnail when a raster preview with the
/// same file stem (e.g. `pelican-bike.png` next to `pelican-bike.svg`) is
/// already shown in the reply.
fn has_raster_for_svg(path: &str, shown: &HashSet<String>) -> bool {
    let p = std::path::Path::new(path);
    if crate::files::FileKind::of(p) != crate::files::FileKind::Svg {
        return false;
    }
    let Some(stem) = p.file_stem() else {
        return false;
    };
    shown.iter().any(|existing| {
        let ep = std::path::Path::new(existing);
        crate::files::FileKind::of(ep) == crate::files::FileKind::Image
            && ep.file_stem() == Some(stem)
    })
}

fn resolve_image_candidate(
    raw: &str,
    roots: &[std::path::PathBuf],
    dir_hints: &[String],
    known_images: &[String],
) -> Option<String> {
    let trimmed = raw.trim().trim_matches('`');
    if trimmed.is_empty() || trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))
        .unwrap_or(trimmed);
    if stripped.contains("://") {
        return None;
    }
    let clean = stripped.strip_prefix("./").unwrap_or(stripped);
    if !is_any_image_path(std::path::Path::new(clean)) {
        return None;
    }
    if let Some(found) = crate::files::resolve(clean, roots) {
        return Some(found.to_string_lossy().into_owned());
    }
    for dir in dir_hints {
        let joined = std::path::Path::new(dir).join(clean);
        if joined.is_file() {
            return Some(
                joined
                    .canonicalize()
                    .unwrap_or(joined)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        let joined_rel = joined.to_string_lossy();
        if let Some(found) = crate::files::resolve(&joined_rel, roots) {
            return Some(found.to_string_lossy().into_owned());
        }
    }
    let fname = std::path::Path::new(clean).file_name();
    for known in known_images {
        let kp = std::path::Path::new(known);
        if (known.ends_with(clean) || (fname.is_some() && kp.file_name() == fname)) && kp.is_file()
        {
            return Some(
                kp.canonicalize()
                    .unwrap_or_else(|_| kp.to_path_buf())
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    None
}

fn extract_block_image_paths(
    block: &TranscriptBlock,
    roots: &[std::path::PathBuf],
    dir_hints: &[String],
    known_images: &[String],
    shown: &mut HashSet<String>,
) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let collect_inline =
        |text: &str, spans: &[crate::markdown::InlineSpan], out: &mut Vec<String>| {
            for span in spans {
                if let Some(link) = &span.link {
                    out.push(link.clone());
                }
                if span.style.code {
                    out.push(text[span.range.clone()].trim().to_string());
                }
            }
            out.extend(crate::files::path_tokens(text));
        };
    match block {
        TranscriptBlock::Paragraph { content, spans, .. }
        | TranscriptBlock::Quote { content, spans, .. } => {
            collect_inline(content, spans, &mut candidates);
        }
        TranscriptBlock::List { items, .. } => {
            for item in items {
                collect_inline(&item.text, &item.spans, &mut candidates);
            }
        }
        _ => {}
    }
    let mut out = Vec::new();
    for cand in candidates {
        if let Some(resolved) = resolve_image_candidate(&cand, roots, dir_hints, known_images)
            && !has_raster_for_svg(&resolved, shown)
            && shown.insert(resolved.clone())
        {
            out.push(resolved);
        }
    }
    out
}

/// Work rows that mark where the turn's final answer can begin.
fn is_step_row(row: &TranscriptBlock) -> bool {
    match row {
        TranscriptBlock::ToolGroup { tools, .. } => !(tools.len() == 1 && tools[0].is_receipt()),
        TranscriptBlock::Reasoning { .. }
        | TranscriptBlock::Plan { .. }
        | TranscriptBlock::Subagent { .. }
        | TranscriptBlock::SubagentGroup { .. } => true,
        TranscriptBlock::Shots { id, .. } => id.contains("#tools"),
        _ => false,
    }
}

/// Standalone approval outcomes join the trace even when there is no tool
/// call to carry their receipt. They can arrive after the final answer.
fn is_approval_receipt_row(row: &TranscriptBlock) -> bool {
    use keel_proto::{Decision, Receipt};

    let TranscriptBlock::ToolGroup { tools, .. } = row else {
        return false;
    };
    let [tool] = tools.as_slice() else {
        return false;
    };
    tool.is_receipt()
        && Receipt::from_summary(&tool.summary).is_some_and(|receipt| {
            matches!(
                receipt.decision,
                Decision::Allowed | Decision::AlwaysAllowed | Decision::Denied
            )
        })
}

/// The live trace line's wording, and the previous one still fading out.
/// Widths are measured by the next frame (`shown_w`, `StepSwap` widths).
#[derive(Clone, Debug)]
pub(super) struct StepLine {
    pub(super) shown: String,
    pub(super) shown_w: Option<f32>,
    pub(super) from: Option<crate::trace_view::StepSwap>,
}

/// One line over the turn's steps. While the turn is running (or a step is
/// still in progress) the line names that step. None when the turn did no
/// visible work.
fn worked_summary(
    rows: &[TranscriptBlock],
    id: String,
    expanded: bool,
    streaming: bool,
) -> Option<TranscriptBlock> {
    worked_summary_at(rows, id, expanded, streaming, crate::timer::now_ms())
}

fn worked_summary_at(
    rows: &[TranscriptBlock],
    id: String,
    expanded: bool,
    streaming: bool,
    now_ms: i64,
) -> Option<TranscriptBlock> {
    let approval_count = rows
        .iter()
        .filter(|row| is_approval_receipt_row(row))
        .count();
    if approval_count == 0 && !rows.iter().any(is_step_row) {
        return None;
    }
    if streaming || turn_is_busy(rows) {
        let (mut label, failed) = current_step_at(rows, now_ms);
        if failed {
            label = "Working".into();
        }
        // Once the trace is open its children already name the live work.
        if expanded
            && rows.iter().any(|r| {
                matches!(
                    r,
                    TranscriptBlock::Subagent { .. } | TranscriptBlock::SubagentGroup { .. }
                )
            })
        {
            label = "Activity".into();
        }
        if streaming && !turn_is_busy(rows) && answer_after_steps(rows) {
            label = "Writing".to_string();
        }
        return Some(TranscriptBlock::TurnSummary {
            id,
            label,
            failed: false,
            expanded,
            live: true,
        });
    }
    let tools: Vec<_> = rows
        .iter()
        .filter(|row| is_step_row(row))
        .flat_map(|row| match row {
            TranscriptBlock::ToolGroup { tools, .. } => tools.as_slice(),
            _ => &[],
        })
        .collect();

    // A script with recorded children is a container, not an extra invocation.
    let wrappers: HashSet<_> = tools
        .iter()
        .filter_map(|t| t.tool_id.rsplit_once("/script/").map(|(id, _)| id))
        .collect();
    let mut seen = HashSet::new();
    let mut calls = 0;
    for tool in tools.iter().rev() {
        if tool.is_receipt() || (tool.name == "script" && wrappers.contains(tool.tool_id.as_str()))
        {
            continue;
        }
        if !tool.tool_id.is_empty() && !seen.insert(tool.tool_id.as_str()) {
            continue;
        }
        calls += 1;
    }
    // Open groups already have member rows. Count a closed group in their place.
    let mut children = 0;
    let mut other_steps = 0;
    for row in rows {
        match row {
            TranscriptBlock::Reasoning { .. } | TranscriptBlock::Plan { .. } => other_steps += 1,
            TranscriptBlock::Subagent { .. } => children += 1,
            TranscriptBlock::SubagentGroup {
                counts,
                expanded: false,
                ..
            } => {
                children += counts.total();
            }
            _ => {}
        }
    }
    other_steps += children;
    let count = match tools.len() + other_steps {
        0 => approval_count.max(1),
        count => count,
    };

    let started = tools.iter().filter_map(|t| t.started_ms).min();
    let ended = tools.iter().filter_map(|t| t.ended_ms).max();
    let duration = match (started, ended) {
        (Some(start), Some(end)) if end > start && (end - start) >= 1000 => {
            let ms = (end - start) as u64;
            let formatted = if ms < 60_000 {
                format!("{:.1}s", ms as f64 / 1000.0)
            } else {
                crate::trace::format_duration(ms)
            };
            Some(formatted)
        }
        _ => None,
    };

    let mut facts = Vec::new();
    if calls > 0 {
        facts.push(format!(
            "{calls} tool call{}",
            if calls == 1 { "" } else { "s" }
        ));
    }
    if children > 0 {
        facts.push(format!(
            "{children} subagent{}",
            if children == 1 { "" } else { "s" }
        ));
    }
    if facts.is_empty() {
        facts.push(format!(
            "{count} step{} completed",
            if count == 1 { "" } else { "s" }
        ));
    } else if children == 0
        && let Some(time) = duration
    {
        // The parent tool timestamps exclude time spent by delegated workers.
        facts.push(time);
    }
    let label = facts.join(" · ");

    Some(TranscriptBlock::TurnSummary {
        id,
        label,
        failed: false,
        expanded,
        live: false,
    })
}

impl KeelWindow {
    fn clear_model_retries(&mut self) {
        if self.model_retries.label().is_some() {
            self.model_retries.clear();
            // A live line may still be mounted during the existing exit animation.
            self.note_live_step("Thinking", std::time::Instant::now());
        }
    }

    fn refresh_retry_step(&mut self, cx: &mut Context<Self>) {
        self.note_live_step(
            self.model_retries.label().unwrap_or("Thinking"),
            std::time::Instant::now(),
        );
        // A collapsed trace line may be replacing the inline loader. Refresh
        // that title too, without inserting a new message or transcript part.
        if let Some(last) = self.msg_order.last().cloned()
            && self.messages.get(&last).is_some_and(|entry| entry.role == "assistant")
        {
            self.publish_rows(&last);
        }
        self.kick_motion(cx);
    }

    fn note_live_step(&mut self, label: &str, now: std::time::Instant) {
        let label = keel_proto::trim_progress_label(label);
        let previous = self
            .step_line
            .take()
            .or_else(|| Some(next_step_line(None, "Thinking", now)));
        self.step_line = Some(next_step_line(previous, label, now));
    }
}

/// The live line after its wording becomes `label` at `now`. The latest
/// wording always wins and nothing plays twice:
/// - a wording replaced within [`STEP_RETARGET`] was never readable, so the
///   new one takes its place in the same swap;
/// - one replaced mid-arrival leaves from where it was (opacity, lift, width);
/// - returning to wording still leaving reverses from its current opacity.
fn next_step_line(line: Option<StepLine>, label: &str, now: std::time::Instant) -> StepLine {
    use crate::trace_view::{STEP_DELAY, STEP_RETARGET, StepSwap};
    let Some(line) = line else {
        return StepLine {
            shown: label.to_string(),
            shown_w: None,
            from: None,
        };
    };
    if line.shown == label {
        return line;
    }
    let from = match line.from {
        Some(swap) if swap.from == label && swap.running(now) => {
            let (alpha, lift, width) = swap.arrival_at(now);
            let (_, exit) = swap.progress(now);
            Some(StepSwap {
                from: line.shown.clone(),
                at: now,
                width_at: now,
                alpha,
                lift,
                enter_alpha: swap.alpha * (1. - exit),
                enter_lift: swap.lift + crate::trace_view::STEP_RISE * exit,
                from_w: width,
                to_w: None,
                delay: STEP_DELAY,
            })
        }
        Some(swap) if now.saturating_duration_since(swap.at) < STEP_RETARGET => {
            (swap.from != label).then(|| {
                let width = swap.arrival_at(now).2;
                StepSwap {
                    from_w: width,
                    to_w: None,
                    width_at: now,
                    ..swap
                }
            })
        }
        Some(swap) if swap.running(now) => {
            let (alpha, lift, width) = swap.arrival_at(now);
            Some(StepSwap {
                from: line.shown.clone(),
                at: now,
                width_at: now,
                alpha,
                lift,
                enter_alpha: 0.,
                enter_lift: -crate::trace_view::STEP_RISE,
                from_w: width.or(line.shown_w),
                to_w: None,
                delay: STEP_DELAY,
            })
        }
        _ => Some(StepSwap::fresh(line.shown, now, line.shown_w)),
    };
    StepLine {
        shown: label.to_string(),
        shown_w: None,
        from,
    }
}

/// A tool, plan, or subagent is still in progress.
/// When a turn is no longer running (e.g. after an abrupt app close or restart),
/// settle any orphaned in-progress tools, plans, or subagents so the transcript
/// never displays a stuck live loader forever.
pub(super) fn settle_stale_live_rows(rows: &mut [TranscriptBlock], settle_children: bool) {
    for row in rows {
        match row {
            TranscriptBlock::ToolGroup { tools, .. } => {
                for tool in tools {
                    if tool.is_live() {
                        tool.state = "aborted".into();
                    }
                }
            }
            TranscriptBlock::Plan { live, .. } => *live = false,
            TranscriptBlock::Subagent { state, .. } if settle_children && crate::subagent_state::ChildState::parse(state).live() => {
                *state = "interrupted".into();
            }
            TranscriptBlock::SubagentGroup { counts, .. } if settle_children => counts.settle(),
            _ => {}
        }
    }
}

fn turn_is_busy(rows: &[TranscriptBlock]) -> bool {
    rows.iter().any(|row| match row {
        TranscriptBlock::ToolGroup { tools, .. } => tools
            .iter()
            .any(|tool| tool.is_live() && !tool.is_receipt()),
        TranscriptBlock::Plan { live, .. } => *live,
        TranscriptBlock::Subagent { state, .. } => crate::subagent_state::ChildState::parse(state).live(),
        TranscriptBlock::SubagentGroup { counts, .. } => counts.live(),
        _ => false,
    })
}

/// The answer has started: a paragraph after the last step.
fn answer_after_steps(rows: &[TranscriptBlock]) -> bool {
    let Some(last) = rows.iter().rposition(is_step_row) else {
        return false;
    };
    rows[last + 1..]
        .iter()
        .any(|row| matches!(row, TranscriptBlock::Paragraph { .. }))
}

/// What the collapsed line says while the turn runs: the newest running
/// tool's title (agent label, else "Working"), with ` +N` when more tools
/// run in parallel; else the plan item in progress; else "Thinking".
#[allow(dead_code)]
fn current_step(rows: &[TranscriptBlock]) -> (String, bool) {
    current_step_at(rows, crate::timer::now_ms())
}

/// Brief pause hysteresis between tools: holds the last completed tool's label
/// during brief inter-tool thinking/reasoning tokens (~400ms) rather than rapidly
/// bouncing between "Tool 1" <-> "Thinking" <-> "Tool 2".
pub(crate) const REASONING_HYSTERESIS_MS: i64 = 400;

fn current_step_at(rows: &[TranscriptBlock], now_ms: i64) -> (String, bool) {
    let mut now: Option<(String, bool, bool)> = None;
    let mut live_tools = 0u32;
    let mut last_tool_ended_ms: Option<i64> = None;
    for row in rows {
        match row {
            TranscriptBlock::ToolGroup { tools, .. } => {
                let script_parents: std::collections::HashMap<&str, &str> = tools
                    .iter()
                    .filter(|t| !t.is_receipt() && t.name == "script")
                    .map(|t| (t.tool_id.as_str(), t.label.trim()))
                    .collect();
                for tool in tools {
                    if tool.is_receipt() {
                        continue;
                    }
                    let step = crate::trace::TraceStep::from(tool);
                    let live = matches!(
                        step.status,
                        crate::trace::StepStatus::Running | crate::trace::StepStatus::Pending
                    );
                    let parent_script_label = tool
                        .tool_id
                        .rsplit_once("/script/")
                        .and_then(|(parent_id, _)| script_parents.get(parent_id).copied());
                    if live && parent_script_label.is_none() {
                        live_tools += 1;
                    } else if !live && let Some(end) = step.ended_ms {
                        last_tool_ended_ms =
                            Some(last_tool_ended_ms.map_or(end, |prev| prev.max(end)));
                    }
                    let title = if !step.label.is_empty() {
                        step.label.clone()
                    } else if let Some(parent_label) =
                        parent_script_label.filter(|label| !label.is_empty())
                    {
                        parent_label.to_string()
                    } else {
                        loader_step_title(&step)
                    };
                    hold(
                        &mut now,
                        title,
                        step.status == crate::trace::StepStatus::Error,
                        live,
                    );
                }
            }
            TranscriptBlock::Plan {
                entries,
                live: true,
                ..
            } => {
                let title = entries
                    .iter()
                    .find(|entry| {
                        matches!(
                            entry.status.as_str(),
                            "in_progress" | "inProgress" | "running"
                        )
                    })
                    .map(|entry| one_line(&entry.content))
                    .unwrap_or_else(|| "Planning".to_string());
                hold(&mut now, title, false, true);
            }
            TranscriptBlock::SubagentGroup { counts, expanded: false, .. } if counts.live() => {
                let title = if counts.waiting > 0 {
                    "Subagent waiting for input".into()
                } else if counts.running == 1 {
                    "Running subagent".into()
                } else {
                    format!("Running {} subagents", counts.running)
                };
                hold(&mut now, title, false, true);
            }
            TranscriptBlock::Subagent { state, .. } if crate::subagent_state::ChildState::parse(state) == crate::subagent_state::ChildState::Waiting => {
                hold(&mut now, "Subagent waiting for input".into(), false, true);
            }
            TranscriptBlock::Subagent { name, state, .. } if state == "running" => {
                // Fresh subagents started together read as a count.
                let fresh_running = rows
                    .iter()
                    .filter(|r| {
                        matches!(r, TranscriptBlock::Subagent { name, state, .. }
                            if state == "running" && name.trim() == "subagent")
                    })
                    .count();
                let title = if name.trim() == "subagent" && fresh_running > 1 {
                    format!("Running {fresh_running} subagents")
                } else {
                    subagent_running(name)
                };
                hold(&mut now, title, false, true);
            }
            TranscriptBlock::Reasoning { .. } => {
                let in_hysteresis = live_tools == 0
                    && last_tool_ended_ms.is_some_and(|end| {
                        let diff = now_ms - end;
                        diff >= -50 && diff < REASONING_HYSTERESIS_MS
                    });
                if !in_hysteresis {
                    hold(&mut now, "Thinking".to_string(), false, false);
                }
            }
            _ => {}
        }
    }
    let (mut title, failed) = now
        .map(|(title, failed, _)| (title, failed))
        .unwrap_or(("Thinking".to_string(), false));
    title = keel_proto::trim_progress_label(&title).to_string();
    if live_tools > 1 {
        title = format!("{title} +{}", live_tools - 1);
    }
    (title, failed)
}

/// Keep a step that is still running. A settled step only fills in when nothing is.
fn hold(now: &mut Option<(String, bool, bool)>, title: String, failed: bool, live: bool) {
    if live || now.as_ref().is_none_or(|(_, _, held)| !held) {
        *now = Some((title, failed, live));
    }
}

/// Plain-English loader bar title for a trace step. Uses the agent-provided
/// `label` when present, and falls back to a clean description of the step kind
/// and status without exposing raw commands, flags, or file paths.
fn loader_step_title(step: &crate::trace::TraceStep) -> String {
    if !step.label.is_empty() {
        return step.label.clone();
    }
    use crate::trace::{StepKind, StepStatus};
    match step.kind {
        StepKind::Plan | StepKind::Memory => step.title(),
        StepKind::Browser => match step.status {
            StepStatus::Running | StepStatus::Pending => "Using the browser".to_string(),
            StepStatus::Done => "Used the browser".to_string(),
            StepStatus::Error => "Browser action failed".to_string(),
            StepStatus::Cancelled => "Stopped browser action".to_string(),
        },
        StepKind::Read => match step.status {
            StepStatus::Running | StepStatus::Pending => "Reading files".to_string(),
            StepStatus::Done => "Read files".to_string(),
            StepStatus::Error => "Couldn't read files".to_string(),
            StepStatus::Cancelled => "Stopped reading files".to_string(),
        },
        StepKind::Edit => match step.status {
            StepStatus::Running | StepStatus::Pending => "Editing files".to_string(),
            StepStatus::Done => "Edited files".to_string(),
            StepStatus::Error => "Couldn't edit files".to_string(),
            StepStatus::Cancelled => "Stopped editing files".to_string(),
        },
        StepKind::Delete => match step.status {
            StepStatus::Running | StepStatus::Pending => "Deleting files".to_string(),
            StepStatus::Done => "Deleted files".to_string(),
            StepStatus::Error => "Couldn't delete files".to_string(),
            StepStatus::Cancelled => "Stopped deleting files".to_string(),
        },
        StepKind::Move => match step.status {
            StepStatus::Running | StepStatus::Pending => "Moving files".to_string(),
            StepStatus::Done => "Moved files".to_string(),
            StepStatus::Error => "Couldn't move files".to_string(),
            StepStatus::Cancelled => "Stopped moving files".to_string(),
        },
        StepKind::Search => match step.status {
            StepStatus::Running | StepStatus::Pending => "Searching the project".to_string(),
            StepStatus::Done => "Searched the project".to_string(),
            StepStatus::Error => "Couldn't search the project".to_string(),
            StepStatus::Cancelled => "Stopped searching".to_string(),
        },
        StepKind::Execute => match step.status {
            StepStatus::Running | StepStatus::Pending => "Running a command".to_string(),
            StepStatus::Done => "Ran a command".to_string(),
            StepStatus::Error => "Command failed".to_string(),
            StepStatus::Cancelled => "Stopped running command".to_string(),
        },
        StepKind::Fetch => match step.status {
            StepStatus::Running | StepStatus::Pending => "Fetching web content".to_string(),
            StepStatus::Done => "Fetched web content".to_string(),
            StepStatus::Error => "Couldn't fetch web content".to_string(),
            StepStatus::Cancelled => "Stopped fetching".to_string(),
        },
        StepKind::Sources => match step.status {
            StepStatus::Running | StepStatus::Pending => "Checking sources".to_string(),
            StepStatus::Done => "Checked sources".to_string(),
            StepStatus::Error => "Couldn't check sources".to_string(),
            StepStatus::Cancelled => "Stopped checking sources".to_string(),
        },
        StepKind::SwitchMode => match step.status {
            StepStatus::Running | StepStatus::Pending => "Switching modes".to_string(),
            StepStatus::Done => "Switched modes".to_string(),
            StepStatus::Error => "Couldn't switch modes".to_string(),
            StepStatus::Cancelled => "Stopped switching modes".to_string(),
        },
        StepKind::Subagent => match step.status {
            StepStatus::Running | StepStatus::Pending => "Running an agent".to_string(),
            StepStatus::Done => "Ran an agent".to_string(),
            StepStatus::Error => "Agent task failed".to_string(),
            StepStatus::Cancelled => "Stopped agent".to_string(),
        },
        StepKind::Think => match step.status {
            StepStatus::Running | StepStatus::Pending => "Thinking".to_string(),
            StepStatus::Done => "Thought".to_string(),
            StepStatus::Error => "Thinking failed".to_string(),
            StepStatus::Cancelled => "Stopped thinking".to_string(),
        },
        StepKind::Other => match step.status {
            StepStatus::Running | StepStatus::Pending => "Working".to_string(),
            StepStatus::Done => "Done".to_string(),
            StepStatus::Error => "Step failed".to_string(),
            StepStatus::Cancelled => "Stopped".to_string(),
        },
    }
}

fn one_line(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = keel_proto::trim_progress_label(&text);
    if text.chars().count() <= 72 {
        text.to_string()
    } else {
        let head: String = text.chars().take(72).collect();
        keel_proto::trim_progress_label(head.trim()).to_string()
    }
}

fn subagent_running(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() || keel_proto::bots::bot_id_from_subagent(name).is_some() {
        "Running subagent".to_string()
    } else if name.ends_with("agent") {
        format!("Running {name}")
    } else {
        format!("Running {name} agent")
    }
}

fn teammate_media(row: &TranscriptBlock) -> bool {
    match row {
        TranscriptBlock::Images { .. } | TranscriptBlock::Shots { .. } => true,
        TranscriptBlock::Rich { spec, .. } => matches!(spec["component"].as_str(), Some("model" | "video"))
            || spec["sections"].as_array().is_some_and(|sections| sections.iter()
                .any(|s| matches!(s["component"].as_str(), Some("model" | "video")))),
        _ => false,
    }
}

/// Rendered components (diagrams, charts, rich cards, etc.) that wait while
/// the turn is still in a live thinking/working phase instead of showing up
/// bare beneath "Thinking".
fn is_component_row(row: &TranscriptBlock) -> bool {
    match row {
        TranscriptBlock::Code {
            language: Some(lang),
            ..
        } => matches!(lang.trim(), "mermaid" | "diagram"),
        TranscriptBlock::Rich { .. }
        | TranscriptBlock::DecisionBrief { .. }
        | TranscriptBlock::Chart { .. }
        | TranscriptBlock::Choices { .. }
        | TranscriptBlock::Tests { .. }
        | TranscriptBlock::MrCard { .. }
        | TranscriptBlock::Steps { .. }
        | TranscriptBlock::Compare { .. }
        | TranscriptBlock::PlanCard { .. }
        | TranscriptBlock::Images { .. } => true,
        TranscriptBlock::Shots { id, .. } => id
            .split_once('#')
            .is_some_and(|(_, part)| part.starts_with("ui-")),
        _ => false,
    }
}

fn is_thinking_summary(summary: &TranscriptBlock) -> bool {
    matches!(
        summary,
        TranscriptBlock::TurnSummary {
            live: true,
            label,
            ..
        } if label != "Writing"
    )
}

fn present_turn_rows(
    head: &str,
    rows: Vec<TranscriptBlock>,
    summary: Option<TranscriptBlock>,
    layout: TurnLayout,
    open: bool,
    streaming: bool,
) -> Vec<TranscriptBlock> {
    present_turn_rows_keeping(
        head,
        rows,
        summary,
        layout,
        open,
        streaming,
        &HashSet::new(),
    )
}

fn present_turn_rows_keeping(
    head: &str,
    mut rows: Vec<TranscriptBlock>,
    summary: Option<TranscriptBlock>,
    layout: TurnLayout,
    open: bool,
    streaming: bool,
    shown_components: &HashSet<String>,
) -> Vec<TranscriptBlock> {
    // Regular chat streams callouts in place. Bot replies collect them at the end.
    let callouts: Vec<_> = rows
        .extract_if(.., |row| layout != TurnLayout::Agent && matches!(row, TranscriptBlock::Callout { .. }))
        .collect();
    // Historical frame references can live across several assistant
    // messages in this turn. Never merge across turns; present them together
    // under the settled reply just like newly deferred frame references.
    let mut frame_tags = Vec::new();
    for row in rows.extract_if(.., |row| {
        matches!(row, TranscriptBlock::DesignFrames { .. })
    }) {
        if let TranscriptBlock::DesignFrames { tags, .. } = row {
            for tag in tags {
                tag.push_into(&mut frame_tags);
            }
        }
    }
    if !streaming && !frame_tags.is_empty() {
        // Decide where the finished answer starts before folding or dropping
        // narration, independently of whether the user has opened the trace.
        let reply_start = rows.iter().rposition(is_step_row).map_or(0, |ix| ix + 1);
        frame_tags = crate::turn::attach_reply_frame_links(&mut rows[reply_start..], frame_tags);
    }
    if layout != TurnLayout::Agent {
        // Tool screenshots are private work, including in old journals. Explicit
        // image cards and Markdown image attachments have separate row IDs.
        rows.retain(|row| !matches!(row, TranscriptBlock::Shots { id, .. }
            if crate::turn::is_tool_preview_row(id) || crate::turn::is_dm_work_previews(id)));
        if streaming {
            rows.retain(|row| !teammate_media(row));
        }
        rows = group_bot_reply_rows(head, rows, layout);
        if layout == TurnLayout::Direct {
            // Hidden operations drive the live footer and reply handoff.
            // Never persist a summary, count or reasoning row in the DM list.
            rows.retain(|row| !matches!(row,
                TranscriptBlock::Reasoning { .. }
                | TranscriptBlock::TurnSummary { .. }
            ) && !matches!(row, TranscriptBlock::ToolOutcomeSummary { id, .. }
                if !id.ends_with("#verification")));
        }
    } else if let Some(summary) = summary {
        // Hold unshown components (diagrams, cards, etc.) while the turn is
        // still thinking or running tools so they never appear bare beneath
        // "Thinking". Keep any component that was already revealed.
        if streaming && is_thinking_summary(&summary) {
            rows.retain(|row| !is_component_row(row) || shown_components.contains(row.id()));
        }
        // Public text stays where it arrived, even if another tool follows.
        // Only work belongs behind the disclosure in a regular session.
        let work = |row: &TranscriptBlock| is_step_row(row) || is_approval_receipt_row(row);
        if let Some(first) = rows.iter().position(work) {
            if !open {
                rows.retain(|row| !work(row));
            }
            rows.insert(first, summary);
        }
    }
    if !streaming {
        if !frame_tags.is_empty() {
            rows.push(TranscriptBlock::DesignFrames {
                id: format!("{head}#ui-design-frames"),
                tags: frame_tags,
            });
        }
        rows.extend(callouts);
    }
    if layout == TurnLayout::Direct {
        crate::turn::present_dm_artifacts(head, &mut rows, streaming);
    }
    rows
}

/// Public output has its own motion and Stop boundary, independent of work.
pub(crate) fn is_reply_content(row: &TranscriptBlock) -> bool {
    !is_step_row(row) && !matches!(row,
        TranscriptBlock::ToolGroup { .. } | TranscriptBlock::TurnSummary { .. }
        | TranscriptBlock::TraceNotes { .. } | TranscriptBlock::ToolOutcomeSummary { .. }
        | TranscriptBlock::Interim(_) | TranscriptBlock::UserMessage { .. })
}

fn retain_published_reply(rows: &mut Vec<TranscriptBlock>, published: &[TranscriptBlock]) {
    // Keep trace expansion and tool settlement live. Replay the visible output
    // in order even if a late markdown parse merged or split its original IDs.
    let mut saved = published.iter();
    rows.retain_mut(|row| {
        if !is_reply_content(row) { return true; }
        let Some(block) = saved.next() else { return false };
        *row = block.clone();
        true
    });
    rows.extend(saved.cloned());
}

/// Side chat folds steps and narration behind `summary`. While the turn is streaming,
/// trailing prose is provisional: it may introduce the next tool, so it must
/// never paint outside the trace. Once the turn settles, only prose after the
/// last step is revealed as the answer.
/// Cards (choices, charts, tests...) keep their place either way. Collapsed,
/// the line sits where the first folded row was. Expanded, it leads the
/// trace, and narration shows as muted prose among the steps.
fn fold_turn_rows(
    mut rows: Vec<TranscriptBlock>,
    summary: TranscriptBlock,
    open: bool,
    streaming: bool,
) -> Vec<TranscriptBlock> {
    let hold_components = streaming && is_thinking_summary(&summary);
    let reply_start = rows.iter().rposition(is_step_row).map_or(0, |ix| ix + 1);
    // Give receipts that arrived late a place above the final answer. They
    // never move the boundary that separates tool narration from that answer.
    if !streaming && rows[reply_start..].iter().any(is_approval_receipt_row) {
        let (approvals, reply): (Vec<_>, Vec<_>) =
            rows.drain(reply_start..).partition(is_approval_receipt_row);
        rows.extend(approvals);
        rows.extend(reply);
    }
    let folds = |ix: usize, row: &TranscriptBlock| {
        is_step_row(row)
            || is_approval_receipt_row(row)
            || ((streaming || ix < reply_start) && is_trace_text(row))
    };
    let Some(first) = rows.iter().enumerate().position(|(ix, row)| folds(ix, row)) else {
        return rows;
    };
    let mut out = Vec::with_capacity(rows.len() + 1);
    for (ix, row) in rows.into_iter().enumerate() {
        if ix == first {
            out.push(summary.clone());
        }
        if hold_components && is_component_row(&row) {
            continue;
        }
        if !folds(ix, &row) {
            out.push(row);
        } else if open {
            out.push(interim(row));
        }
    }
    out
}

/// Group notes only after the answer boundary has been determined. The
/// original reasoning IDs carry each note's independent expansion state.
fn group_trace_notes(rows: &mut Vec<TranscriptBlock>, head: &str, expanded: &HashSet<String>) {
    let count = rows
        .iter()
        .filter(|r| matches!(r, TranscriptBlock::Reasoning { .. }))
        .count();
    if count == 0
        || !rows
            .iter()
            .any(|r| matches!(r, TranscriptBlock::ToolGroup { .. }) && is_step_row(r))
    {
        return;
    }
    let Some(index) = rows
        .iter()
        .position(|r| matches!(r, TranscriptBlock::TurnSummary { .. }))
    else {
        return;
    };
    let id = format!("{head}#trace-notes");
    let show = expanded.contains(&id);
    if !show {
        rows.retain(|r| !matches!(r, TranscriptBlock::Reasoning { .. }));
    }
    rows.insert(
        index + 1,
        TranscriptBlock::TraceNotes {
            id,
            count,
            expanded: show,
        },
    );
}

/// A stepless live turn whose text is still one short paragraph: likely the
/// narration that introduces the first tool, not the answer.
fn opening_is_provisional(rows: &[TranscriptBlock]) -> bool {
    let text: Vec<_> = rows.iter().filter(|row| is_trace_text(row)).collect();
    match text.as_slice() {
        [TranscriptBlock::Paragraph { content, .. }] => {
            content.chars().count() <= OPENING_HOLD_CHARS
        }
        _ => false,
    }
}

/// Longer than this, opening text is an answer and streams as usual.
const OPENING_HOLD_CHARS: usize = 280;

/// Text the agent writes between steps, which folds with them.
pub(crate) fn is_trace_text(row: &TranscriptBlock) -> bool {
    // Generated diagrams use the code renderer but are UI cards, not narration.
    if let TranscriptBlock::Code {
        id,
        language: Some(language),
        ..
    } = row
        && matches!(language.as_str(), "mermaid" | "diagram")
        && id
            .split_once('#')
            .is_some_and(|(_, part)| part.starts_with("ui-"))
    {
        return false;
    }
    matches!(
        row,
        TranscriptBlock::Paragraph { .. }
            | TranscriptBlock::Heading { .. }
            | TranscriptBlock::List { .. }
            | TranscriptBlock::Quote { .. }
            | TranscriptBlock::Code { .. }
            | TranscriptBlock::Table { .. }
            | TranscriptBlock::Rule { .. }
    )
}

/// Prose inside the fold is drawn muted; code and tables stay as they are.
fn interim(row: TranscriptBlock) -> TranscriptBlock {
    match row {
        TranscriptBlock::Paragraph { .. }
        | TranscriptBlock::Heading { .. }
        | TranscriptBlock::List { .. }
        | TranscriptBlock::Quote { .. } => TranscriptBlock::Interim(Box::new(row)),
        row => row,
    }
}

#[cfg(test)]
mod image_gallery_tests {
    use super::*;

    #[test]
    fn resolve_image_candidate_finds_relative_and_dir_hint_images() {
        let dir = std::env::temp_dir().join(format!("keel-img-resolve-{}", std::process::id()));
        let sub = dir.join("docs/screenshots/944");
        std::fs::create_dir_all(&sub).unwrap();
        let shot1 = sub.join("list-total-nilai.png");
        let shot2 = sub.join("list-tax-columns.png");
        std::fs::write(&shot1, b"png").unwrap();
        std::fs::write(&shot2, b"png").unwrap();

        let roots = vec![dir.clone()];
        let hints = vec!["docs/screenshots/944".to_string()];
        let found1 = resolve_image_candidate(
            "docs/screenshots/944/list-total-nilai.png",
            &roots,
            &[],
            &[],
        )
        .unwrap();
        assert!(found1.ends_with("list-total-nilai.png"));

        // Basename only, resolved via directory hint mentioned in the reply.
        let found2 = resolve_image_candidate("list-tax-columns.png", &roots, &hints, &[]).unwrap();
        assert!(found2.ends_with("list-tax-columns.png"));

        // Non-image files are ignored, while SVGs resolve cleanly and dedup
        // against a same-stem raster preview when one is already shown.
        let svg = sub.join("pelican-bike.svg");
        let png = sub.join("pelican-bike.png");
        std::fs::write(&svg, b"<svg/>").unwrap();
        std::fs::write(&png, b"png").unwrap();
        assert!(resolve_image_candidate("Cargo.toml", &roots, &hints, &[]).is_none());
        let found_svg = resolve_image_candidate("pelican-bike.svg", &roots, &hints, &[]).unwrap();
        let found_png = resolve_image_candidate("pelican-bike.png", &roots, &hints, &[]).unwrap();
        let mut shown = HashSet::new();
        assert!(!has_raster_for_svg(&found_svg, &shown));
        shown.insert(found_png);
        assert!(has_raster_for_svg(&found_svg, &shown));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn extract_block_image_paths_pulls_inline_code_and_links_without_dups() {
        let dir = std::env::temp_dir().join(format!("keel-img-extract-{}", std::process::id()));
        let sub = dir.join("docs/screenshots/944");
        std::fs::create_dir_all(&sub).unwrap();
        for name in ["a.png", "b.png", "c.png", "d.png"] {
            std::fs::write(sub.join(name), b"png").unwrap();
        }
        let roots = vec![dir.clone()];
        let hints = vec!["docs/screenshots/944".to_string()];
        let mut shown = HashSet::new();
        let block = TranscriptBlock::List {
            id: "m#0".into(),
            items: vec![
                crate::markdown::ListItem {
                    marker: "•".into(),
                    depth: 0,
                    text: "a.png first".into(),
                    spans: vec![crate::markdown::InlineSpan {
                        range: 0..5,
                        style: crate::markdown::InlineStyle {
                            code: true,
                            ..Default::default()
                        },
                        link: None,
                        frame_link: None,
                    }],
                    task: None,
                },
                crate::markdown::ListItem {
                    marker: "•".into(),
                    depth: 0,
                    text: "b.png and c.png and d.png".into(),
                    spans: Vec::new(),
                    task: None,
                },
            ],
        };
        let extracted = extract_block_image_paths(&block, &roots, &hints, &[], &mut shown);
        assert_eq!(extracted.len(), 4);
        // Second call deduplicates against `shown`.
        assert!(extract_block_image_paths(&block, &roots, &hints, &[], &mut shown).is_empty());

        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The model section's skeleton-to-rows crossfade and height glide.
pub(super) const MODEL_FADE_MS: u64 = 220;
