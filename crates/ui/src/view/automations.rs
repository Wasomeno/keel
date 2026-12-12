//! Keel Automations UI: Codex-style Review Queue + Schedules management + New/Edit modal.

use gpui::{
    AnimationExt, AnyElement, ClickEvent, Context, ElementId, Entity, IntoElement, ScrollHandle,
    Window, div, prelude::*,
};
use gpui_base::input::InputState;
use keel_proto::automations::{
    AUTOMATION_SCHEMA_VERSION, AutomationConfig, AutomationEntry, AutomationExecution,
    AutomationExecutionMode, AutomationReviewState, AutomationSchedule, AutomationScheduleKind,
    AutomationTemplate, MissedPolicy, starter_templates,
};
use keel_theme::Tokens;

use super::settings::{ButtonKind, button, icon_button, toggle};
use super::{KeelWindow, menu_action, menu_separator};
use crate::hover_fade::HoverFadeExt;
use crate::icons::Icon;
use crate::state::{AppState, ChatItem};
use crate::style::{CONTROL_H, KeelStyled, MONO, c, r_lg, r_md, r_sm, zpx};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum AutomationsTab {
    #[default]
    ReviewQueue,
    Schedules,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AutomationSelect {
    Workspace,
    Schedule,
    Weekday,
    ExecutionMode,
}

pub(super) struct AutomationDraft {
    pub(super) editing_id: Option<String>,
    pub(super) name_input: Entity<InputState>,
    pub(super) prompt_input: Entity<InputState>,
    pub(super) time_input: Entity<InputState>,
    pub(super) cron_input: Entity<InputState>,
    pub(super) enabled: bool,
    pub(super) space_id: String,
    pub(super) cwd: String,
    pub(super) schedule_kind: AutomationScheduleKind,
    pub(super) weekday: u8,
    pub(super) missed_policy: MissedPolicy,
    pub(super) execution_mode: AutomationExecutionMode,
    pub(super) memory: bool,
    pub(super) saving: bool,
    pub(super) error: Option<String>,
    pub(super) preview_key: String,
    pub(super) preview_runs: Vec<String>,
    pub(super) preview_error: Option<String>,
    pub(super) open_select: Option<AutomationSelect>,
    pub(super) closing_select: Option<(AutomationSelect, u64)>,
    pub(super) select_gen: u64,
    pub(super) select_scroll: ScrollHandle,
}

pub(super) struct MemoryDraft {
    pub(super) automation_id: String,
    pub(super) automation_name: String,
    pub(super) path: String,
    pub(super) input: Entity<InputState>,
    pub(super) loading: bool,
    pub(super) saving: bool,
    pub(super) error: Option<String>,
}

#[derive(Default, Clone)]
pub(super) struct RunDetailCache {
    pub(super) key: String,
    pub(super) assistant_messages: Vec<String>,
    pub(super) tool_calls: u64,
    pub(super) git_branch: Option<String>,
    pub(super) git_additions: i64,
    pub(super) git_deletions: i64,
    pub(super) git_files: i64,
    pub(super) loading: bool,
}

#[derive(Default)]
pub(super) struct AutomationsUi {
    pub(super) open: bool,
    pub(super) tab: AutomationsTab,
    pub(super) entries: Vec<AutomationEntry>,
    pub(super) loading: bool,
    pub(super) load_gen: u64,
    pub(super) error: Option<String>,
    pub(super) selected_run_chat_id: Option<String>,
    pub(super) show_archived: bool,
    pub(super) running_id: Option<String>,
    pub(super) daemon_supported: bool,
    pub(super) daemon_running: bool,
    pub(super) daemon_enabling: bool,
    pub(super) daemon_dismissed: bool,
    pub(super) modal_gen: u64,
    pub(super) memory_gen: u64,
    pub(super) tab_gen: u64,
    pub(super) draft: Option<AutomationDraft>,
    pub(super) memory_draft: Option<MemoryDraft>,
    pub(super) run_detail: RunDetailCache,
    pub(super) list_scroll: ScrollHandle,
    pub(super) queue_scroll: ScrollHandle,
    pub(super) detail_scroll: ScrollHandle,
    /// Schedules row whose `…` menu is open, and the row that last owned one
    /// (kept so the exit animation still draws after the close).
    pub(super) row_menu: Option<String>,
    pub(super) row_menu_owner: Option<String>,
    /// The `…` menu in the run detail's action bar.
    pub(super) run_menu: bool,
}

fn dropdown_motion<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    leaving: bool,
    reduced: bool,
) -> AnyElement {
    if reduced {
        return el.into_any_element();
    }
    let duration = if leaving {
        std::time::Duration::from_millis(100)
    } else {
        std::time::Duration::from_millis(150)
    };
    el.with_animation(
        id,
        gpui::Animation::new(duration).with_easing(crate::motion::ease_out_strong),
        move |el, delta| {
            if leaving {
                el.opacity(1.0 - delta).relative().top(zpx(-4.0 * delta))
            } else {
                el.opacity((delta * 1.4).min(1.0))
                    .relative()
                    .top(zpx(-6.0 * (1.0 - delta)))
            }
        },
    )
    .into_any_element()
}

fn animated_chevron(
    id: impl Into<ElementId>,
    is_open: bool,
    closing: bool,
    seq: u64,
    t: Tokens,
    reduced: bool,
) -> AnyElement {
    let turn = std::f32::consts::PI;
    let color = c(if is_open { t.accent } else { t.text_faint });
    if reduced || seq == 0 || !(is_open || closing) {
        return div()
            .flex_none()
            .text_color(color)
            .child(Icon::ChevronDown.el(zpx(13.)).with_transformation(
                gpui::Transformation::rotate(gpui::radians(if is_open { turn } else { 0. })),
            ))
            .into_any_element();
    }
    let duration = if is_open {
        std::time::Duration::from_millis(150)
    } else {
        std::time::Duration::from_millis(120)
    };
    div()
        .flex_none()
        .text_color(color)
        .child(Icon::ChevronDown.el(zpx(13.)).with_animation(
            id,
            gpui::Animation::new(duration).with_easing(crate::motion::ease_out_strong),
            move |svg, delta| {
                let angle = if is_open {
                    turn * delta
                } else {
                    turn * (1.0 - delta)
                };
                svg.with_transformation(gpui::Transformation::rotate(gpui::radians(angle)))
            },
        ))
        .into_any_element()
}

/// Every automation runs with full bypass, so "Read-only" no longer exists.
/// Stored automations that still say so run (and show) as a direct workspace run.
fn scope_mode(mode: AutomationExecutionMode) -> AutomationExecutionMode {
    match mode {
        AutomationExecutionMode::ReadOnly => AutomationExecutionMode::Workspace,
        other => other,
    }
}

/// The permission an automation is saved with; the engine forces it either way.
const AUTOMATION_PERMISSION: &str = "full_access";

/// Label and colors for a run's status: Running, Done, Failed, plus the two
/// rare ones (the agent asked a question; a run that stopped reporting).
/// Returns `(label, dot color, label color)`.
fn run_state(disp: keel_proto::DisplayStatus, t: Tokens) -> (&'static str, gpui::Hsla, gpui::Hsla) {
    use keel_proto::DisplayStatus;
    match disp {
        DisplayStatus::Running => ("Running", c(t.accent), c(t.accent)),
        DisplayStatus::AwaitingInput => ("Needs your reply", c(t.warning), c(t.warning)),
        DisplayStatus::Aborted => ("Failed", c(t.danger), c(t.danger)),
        DisplayStatus::Idle => ("Done", c(t.success), c(t.text_muted)),
        DisplayStatus::Unknown => ("Stalled", c(t.text_faint), c(t.text_muted)),
    }
}

/// A static 7 px dot in the status color (list rows: one animated loader per
/// run is enough, and it lives in the detail status line).
fn static_state_dot(disp: keel_proto::DisplayStatus, t: Tokens) -> AnyElement {
    let (_, color, _) = run_state(disp, t);
    div()
        .size(zpx(7.))
        .flex_none()
        .rounded_full()
        .bg(color)
        .into_any_element()
}

/// The status dot: the live dot grid while running, a plain 7 px dot otherwise.
fn run_state_dot(
    disp: keel_proto::DisplayStatus,
    id: &str,
    t: Tokens,
    reduced: bool,
) -> AnyElement {
    let (_, color, _) = run_state(disp, t);
    if disp == keel_proto::DisplayStatus::Running {
        return div()
            .flex_none()
            .child(crate::motion::dot_grid_at(
                color,
                format!("auto-state-{id}"),
                2.,
                1.,
                reduced,
            ))
            .into_any_element();
    }
    div()
        .size(zpx(7.))
        .flex_none()
        .rounded_full()
        .bg(color)
        .into_any_element()
}


/// A dropdown that hangs from the bottom-right corner of its trigger, so its
/// right edge lines up with the trigger's right edge. `gpui::anchored` keeps it
/// inside the window (8 px margin) when the trigger is near an edge, and the
/// deferred draw escapes the scroll container's clip. Place it in a
/// `relative()` wrapper around the trigger.
#[allow(clippy::too_many_arguments)]
fn trigger_menu_below_right(
    id: &'static str,
    t: Tokens,
    width: f32,
    leaving: Option<u64>,
    reduced: bool,
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    items: Vec<AnyElement>,
) -> AnyElement {
    let panel = super::menu_panel(id, t, width, false, items)
        .when(leaving.is_none(), |d| d.on_mouse_down_out(on_dismiss));
    gpui::deferred(
        div()
            .absolute()
            .top(zpx(CONTROL_H + 2.))
            .right_0()
            .w(zpx(0.))
            .h(zpx(0.))
            .child(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopRight)
                    .snap_to_window_with_margin(zpx(8.))
                    .child(super::menu_motion(panel, id, false, leaving, reduced)),
            ),
    )
    .with_priority(1)
    .into_any_element()
}

/// Plain-text lines of a markdown document, with the markers (**, `- `,
/// backticks, `#`, link syntax) resolved by the transcript's own parser.
fn markdown_plain_lines(text: &str) -> Vec<String> {
    use crate::markdown::TranscriptBlock as B;
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        let s = s.trim();
        if !s.is_empty() {
            out.push(s.to_string());
        }
    };
    for block in crate::markdown::parse_markdown_blocks("auto-plain", text) {
        match block {
            B::Paragraph { content, .. }
            | B::Heading { content, .. }
            | B::Quote { content, .. }
            | B::Code { content, .. } => push(&content),
            B::List { items, .. } => {
                for item in items {
                    push(&item.text);
                }
            }
            B::Table { header, rows, .. } => {
                let line = |cells: &[crate::markdown::Inline]| {
                    cells
                        .iter()
                        .map(|c| c.text.trim())
                        .filter(|c| !c.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ")
                };
                push(&line(&header));
                for row in &rows {
                    push(&line(row));
                }
            }
            _ => {}
        }
    }
    out
}

/// One plain line for a list row: the first non-empty line of the markdown,
/// markers stripped.
fn markdown_plain_line(text: &str) -> String {
    markdown_plain_lines(text)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// A run's output text, shared by the list preview and the detail so they
/// cannot disagree: the assistant messages once the detail has loaded, else
/// the chat's last-message preview (without the trailing `---` section).
fn run_output_text(detail_messages: &[String], preview: &str) -> String {
    if !detail_messages.is_empty() {
        return detail_messages.join("\n\n");
    }
    preview
        .split("\n---\n")
        .next()
        .unwrap_or(preview)
        .trim()
        .to_string()
}

fn input_value(input: &Entity<InputState>, cx: &Context<KeelWindow>) -> String {
    input.read(cx).value().to_string()
}

fn relative_time(now_ms: i64, ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return "—".to_string();
    }
    let delta_secs = (now_ms - ts_ms) / 1000;
    if delta_secs.abs() < 60 {
        return if delta_secs >= 0 {
            "just now".to_string()
        } else {
            "in <1m".to_string()
        };
    }
    let future = delta_secs < 0;
    let abs = delta_secs.unsigned_abs();
    let label = if abs < 3600 {
        format!("{}m", abs / 60)
    } else if abs < 86_400 {
        format!("{}h", abs / 3600)
    } else {
        format!("{}d", abs / 86_400)
    };
    if future {
        format!("in {label}")
    } else {
        format!("{label} ago")
    }
}

impl KeelWindow {
    pub(in crate::view) fn open_automations_page(&mut self, cx: &mut Context<Self>) {
        self.close_pages();
        self.automations.open = true;
        self.automations.error = None;
        let unread = self.state.automation_unread_count();
        self.automations.tab = if unread > 0 {
            AutomationsTab::ReviewQueue
        } else {
            AutomationsTab::Schedules
        };
        self.load_automations(cx);
        cx.notify();
    }

    pub(in crate::view) fn load_automations(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.automations.load_gen = self.automations.load_gen.wrapping_add(1);
        let ticket = self.automations.load_gen;
        self.automations.loading = true;
        cx.spawn(async move |this, cx| {
            let res = client.call("automations_list", serde_json::json!({})).await;
            let daemon = client
                .call("automations_daemon_status", serde_json::json!({}))
                .await
                .ok();
            let _ = this.update(cx, |this, cx| {
                if this.automations.load_gen != ticket {
                    return;
                }
                this.automations.loading = false;
                if let Some(d) = daemon {
                    this.automations.daemon_supported = d
                        .get("supported")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    this.automations.daemon_running =
                        d.get("running").and_then(|v| v.as_bool()).unwrap_or(false);
                }
                match res {
                    Ok(v) => {
                        this.automations.entries = v
                            .get("automations")
                            .and_then(|arr| {
                                serde_json::from_value::<Vec<AutomationEntry>>(arr.clone()).ok()
                            })
                            .unwrap_or_default();
                        this.automations.error = None;
                    }
                    Err(err) => {
                        this.automations.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::view) fn open_new_automation_modal(
        &mut self,
        template: Option<&AutomationTemplate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default_space = self
            .state
            .spaces
            .values()
            .find(|s| {
                !s.tombstoned
                    && !s.path.is_empty()
                    && !s.name.eq_ignore_ascii_case("no project")
                    && !s.path.ends_with("/scratch")
            })
            .cloned();

        let (name_str, prompt_str, schedule_kind, time_str, mode, use_space) = match template {
            Some(tpl) => (
                tpl.name.to_string(),
                tpl.prompt.to_string(),
                tpl.schedule_kind,
                tpl.time.to_string(),
                scope_mode(tpl.mode),
                tpl.needs_workspace,
            ),
            None => (
                String::new(),
                String::new(),
                AutomationScheduleKind::Daily,
                "09:00".to_string(),
                AutomationExecutionMode::Workspace,
                true,
            ),
        };

        let (space_id, cwd) = if use_space {
            default_space.map(|s| (s.id, s.path)).unwrap_or_default()
        } else {
            (String::new(), String::new())
        };

        let name_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("e.g. Morning Repo Digest");
            if !name_str.is_empty() {
                input.set_value(name_str, window, cx);
            }
            input
        });
        let prompt_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder("Describe what the agent should check, summarize, or fix...");
            if !prompt_str.is_empty() {
                input.set_value(prompt_str, window, cx);
            }
            input
        });
        let time_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("09:00");
            input.set_value(time_str, window, cx);
            input
        });
        let cron_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("0 9 * * 1-5");
            input.set_value("0 9 * * 1-5".to_string(), window, cx);
            input
        });

        self.automations.modal_gen = self.automations.modal_gen.wrapping_add(1);
        self.automations.draft = Some(AutomationDraft {
            editing_id: None,
            name_input,
            prompt_input,
            time_input,
            cron_input,
            enabled: true,
            space_id,
            cwd,
            schedule_kind,
            weekday: 0,
            missed_policy: MissedPolicy::RunOnce,
            execution_mode: mode,
            memory: true,
            saving: false,
            error: None,
            preview_key: String::new(),
            preview_runs: Vec::new(),
            preview_error: None,
            open_select: None,
            closing_select: None,
            select_gen: 0,
            select_scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    fn open_edit_automation_modal(
        &mut self,
        cfg: &AutomationConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_val = cfg.name.clone();
        let prompt_val = cfg.prompt.clone();
        let time_val = cfg.schedule.display_time().to_string();
        let cron_val = if cfg.schedule.cron.trim().is_empty() {
            "0 9 * * 1-5".to_string()
        } else {
            cfg.schedule.cron.clone()
        };

        let name_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Automation name");
            input.set_value(name_val, window, cx);
            input
        });
        let prompt_input = cx.new(|cx| {
            let mut input =
                InputState::new(window, cx).placeholder("Instructions for the agent...");
            input.set_value(prompt_val, window, cx);
            input
        });
        let time_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("09:00");
            input.set_value(time_val, window, cx);
            input
        });
        let cron_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("0 9 * * 1-5");
            input.set_value(cron_val, window, cx);
            input
        });

        self.automations.modal_gen = self.automations.modal_gen.wrapping_add(1);
        self.automations.draft = Some(AutomationDraft {
            editing_id: Some(cfg.id.clone()),
            name_input,
            prompt_input,
            time_input,
            cron_input,
            enabled: cfg.enabled,
            space_id: cfg.space_id.clone(),
            cwd: cfg.cwd.clone(),
            schedule_kind: cfg.schedule.kind,
            weekday: cfg.schedule.weekday,
            missed_policy: cfg.schedule.missed_policy,
            execution_mode: scope_mode(cfg.execution.mode),
            memory: cfg.execution.memory,
            saving: false,
            error: None,
            preview_key: String::new(),
            preview_runs: Vec::new(),
            preview_error: None,
            open_select: None,
            closing_select: None,
            select_gen: 0,
            select_scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    fn open_memory_modal(
        &mut self,
        automation_id: String,
        automation_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("No saved memory yet. Add notes or state to persist across runs...")
        });
        let input_for_task = input.clone();
        self.automations.memory_gen = self.automations.memory_gen.wrapping_add(1);
        self.automations.memory_draft = Some(MemoryDraft {
            automation_id: automation_id.clone(),
            automation_name,
            path: String::new(),
            input,
            loading: true,
            saving: false,
            error: None,
        });
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = client
                .call(
                    "automations_read_memory",
                    serde_json::json!({ "id": automation_id }),
                )
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(m) = this.automations.memory_draft.as_mut() else {
                    return;
                };
                if m.automation_id != automation_id {
                    return;
                }
                m.loading = false;
                match res {
                    Ok(v) => {
                        m.path = v
                            .get("path")
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .to_string();
                        let content = v
                            .get("content")
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .to_string();
                        input_for_task.update(cx, |state, cx| {
                            state.set_value(content, window, cx);
                        });
                        m.error = None;
                    }
                    Err(err) => {
                        m.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_memory_draft(&mut self, clear: bool, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(m) = self.automations.memory_draft.as_ref() else {
            return;
        };
        let id = m.automation_id.clone();
        let content = if clear {
            String::new()
        } else {
            input_value(&m.input, cx)
        };
        if let Some(m) = self.automations.memory_draft.as_mut() {
            m.saving = true;
            m.error = None;
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "automations_write_memory",
                    serde_json::json!({ "id": id, "content": content }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.automations.memory_draft = None;
                    }
                    Err(err) => {
                        if let Some(m) = this.automations.memory_draft.as_mut() {
                            m.saving = false;
                            m.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_run_detail_if_needed(&mut self, run: &ChatItem, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let key = format!("{}|{}|{:?}", run.id, run.last_message_at, run.status);
        if self.automations.run_detail.key == key {
            return;
        }
        self.automations.run_detail = RunDetailCache {
            key: key.clone(),
            loading: true,
            ..Default::default()
        };
        let chat_id = run.id.clone();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "automations_run_detail",
                    serde_json::json!({ "chat_id": chat_id }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.automations.run_detail.key != key {
                    return;
                }
                this.automations.run_detail.loading = false;
                if let Ok(v) = res {
                    this.automations.run_detail.assistant_messages = v
                        .get("assistant_messages")
                        .and_then(|arr| arr.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|m| m.get("text").and_then(|s| s.as_str()))
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    this.automations.run_detail.tool_calls =
                        v.get("tool_calls").and_then(|n| n.as_u64()).unwrap_or(0);
                    if let Some(git) = v.get("git").and_then(|g| g.as_object()) {
                        this.automations.run_detail.git_branch = git
                            .get("branch")
                            .and_then(|b| b.as_str())
                            .filter(|b| !b.is_empty())
                            .map(str::to_string);
                        this.automations.run_detail.git_additions =
                            git.get("additions").and_then(|n| n.as_i64()).unwrap_or(0);
                        this.automations.run_detail.git_deletions =
                            git.get("deletions").and_then(|n| n.as_i64()).unwrap_or(0);
                        this.automations.run_detail.git_files =
                            git.get("files").and_then(|n| n.as_i64()).unwrap_or(0);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn enable_background_daemon(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.automations.daemon_enabling = true;
        self.automations.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call("automations_enable_daemon", serde_json::json!({}))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.automations.daemon_enabling = false;
                match res {
                    Ok(_) => {
                        this.automations.daemon_running = true;
                    }
                    Err(err) => {
                        this.automations.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_schedule_preview_if_needed(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(draft) = self.automations.draft.as_ref() else {
            return;
        };
        let time = input_value(&draft.time_input, cx).trim().to_string();
        let cron = input_value(&draft.cron_input, cx).trim().to_string();
        let key = format!(
            "{:?}|{}|{}|{}",
            draft.schedule_kind, draft.weekday, time, cron
        );
        if draft.preview_key == key {
            return;
        }
        let schedule = AutomationSchedule {
            kind: draft.schedule_kind,
            time: if time.is_empty() {
                "09:00".into()
            } else {
                time
            },
            weekday: draft.weekday,
            cron,
            missed_policy: draft.missed_policy,
        };
        if let Some(d) = self.automations.draft.as_mut() {
            d.preview_key = key.clone();
            if d.schedule_kind == AutomationScheduleKind::Manual {
                d.preview_runs.clear();
                d.preview_error = None;
                return;
            }
        }
        let payload = serde_json::to_value(&schedule).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let res = client.call("automations_preview_schedule", payload).await;
            let _ = this.update(cx, |this, cx| {
                let Some(d) = this.automations.draft.as_mut() else {
                    return;
                };
                if d.preview_key != key {
                    return;
                }
                match res {
                    Ok(v) => {
                        d.preview_runs = v
                            .get("formatted")
                            .and_then(|arr| serde_json::from_value::<Vec<String>>(arr.clone()).ok())
                            .unwrap_or_default();
                        d.preview_error = None;
                    }
                    Err(err) => {
                        d.preview_runs.clear();
                        d.preview_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn close_automation_select(&mut self, cx: &mut Context<Self>) {
        let reduced = self.reduced();
        let Some(d) = self.automations.draft.as_mut() else {
            return;
        };
        let Some(prev) = d.open_select.take() else {
            return;
        };
        if reduced {
            d.closing_select = None;
            cx.notify();
            return;
        }
        d.select_gen = d.select_gen.wrapping_add(1);
        let seq = d.select_gen;
        d.closing_select = Some((prev, seq));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(105))
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(d) = this.automations.draft.as_mut()
                    && d.closing_select == Some((prev, seq))
                {
                    d.closing_select = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn toggle_automation_select(&mut self, target: AutomationSelect, cx: &mut Context<Self>) {
        let currently_open = self.automations.draft.as_ref().and_then(|d| d.open_select);
        if currently_open == Some(target) {
            self.close_automation_select(cx);
            return;
        }
        if let Some(d) = self.automations.draft.as_mut() {
            d.closing_select = None;
            d.select_gen = d.select_gen.wrapping_add(1);
            d.open_select = Some(target);
        }
        cx.notify();
    }

    fn save_automation_draft(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(draft) = self.automations.draft.as_ref() else {
            return;
        };
        let name = input_value(&draft.name_input, cx).trim().to_string();
        let prompt = input_value(&draft.prompt_input, cx).trim().to_string();
        let time = input_value(&draft.time_input, cx).trim().to_string();
        let cron = input_value(&draft.cron_input, cx).trim().to_string();

        if name.is_empty() {
            if let Some(d) = self.automations.draft.as_mut() {
                d.error = Some("Please enter a name for this automation.".to_string());
            }
            cx.notify();
            return;
        }
        if prompt.is_empty() {
            if let Some(d) = self.automations.draft.as_mut() {
                d.error = Some("Please enter instructions for the agent.".to_string());
            }
            cx.notify();
            return;
        }

        let config = AutomationConfig {
            schema: AUTOMATION_SCHEMA_VERSION,
            id: draft.editing_id.clone().unwrap_or_default(),
            name,
            enabled: draft.enabled,
            space_id: draft.space_id.clone(),
            cwd: draft.cwd.clone(),
            prompt,
            skills: Vec::new(),
            harness: String::new(),
            model: String::new(),
            reasoning: String::new(),
            schedule: AutomationSchedule {
                kind: draft.schedule_kind,
                time: if time.is_empty() {
                    "09:00".into()
                } else {
                    time
                },
                weekday: draft.weekday,
                cron,
                missed_policy: draft.missed_policy,
            },
            execution: AutomationExecution {
                mode: scope_mode(draft.execution_mode),
                permission: AUTOMATION_PERMISSION.to_string(),
                memory: draft.memory,
                ..Default::default()
            },
            created_at: 0,
            updated_at: 0,
        };

        if let Some(d) = self.automations.draft.as_mut() {
            d.saving = true;
            d.error = None;
        }
        cx.notify();

        let payload = serde_json::to_value(&config).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let res = client.call("automations_upsert", payload).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.automations.draft = None;
                        this.load_automations(cx);
                    }
                    Err(err) => {
                        if let Some(d) = this.automations.draft.as_mut() {
                            d.saving = false;
                            d.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_automation_enabled(&mut self, cfg: AutomationConfig, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let mut updated = cfg;
        updated.enabled = !updated.enabled;
        let payload = serde_json::to_value(&updated).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let _ = client.call("automations_upsert", payload).await;
            let _ = this.update(cx, |this, cx| {
                this.load_automations(cx);
            });
        })
        .detach();
    }

    fn delete_automation_by_id(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client
                .call("automations_delete", serde_json::json!({ "id": id }))
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = res {
                    this.automations.error = Some(err.to_string());
                }
                this.load_automations(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn run_automation_now(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.automations.running_id = Some(id.clone());
        self.automations.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call("automations_run_now", serde_json::json!({ "id": id }))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.automations.running_id = None;
                match res {
                    Ok(v) => {
                        if let Some(chat_id) = v.get("chat_id").and_then(|c| c.as_str()) {
                            this.automations.selected_run_chat_id = Some(chat_id.to_string());
                            this.automations.tab = AutomationsTab::ReviewQueue;
                        }
                        this.load_automations(cx);
                    }
                    Err(err) => {
                        this.automations.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_automation_run_review_state(
        &mut self,
        chat_id: String,
        review_state: AutomationReviewState,
        open_after_promote: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "automations_set_review_state",
                    serde_json::json!({
                        "chat_id": chat_id,
                        "review_state": review_state,
                    }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        if open_after_promote {
                            this.close_pages();
                            this.state.open_or_focus_tab(&chat_id);
                        } else if this.automations.selected_run_chat_id.as_deref()
                            == Some(chat_id.as_str())
                        {
                            this.automations.selected_run_chat_id = None;
                        }
                        this.load_automations(cx);
                    }
                    Err(err) => {
                        this.automations.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_automations_page(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let unread_count = self.state.automation_unread_count();
        let total_schedules = self.automations.entries.len();
        let tab = self.automations.tab;

        let seg_btn = |id: &'static str,
                       label: String,
                       badge: Option<usize>,
                       active: bool,
                       target: AutomationsTab| {
            div()
                .id(id)
                .px(zpx(12.))
                .h(zpx(28.))
                .rounded(r_sm())
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .text_size(zpx(13.))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(c(if active { t.text } else { t.text_muted }))
                .when(active, |d| {
                    d.bg(c(t.surface))
                        .border_1()
                        .border_color(c(t.border).opacity(0.6))
                })
                .when(!active, |d| d.hover_fade(c(t.hover), None))
                .active(|s| s.opacity(0.75))
                .child(label)
                .when_some(badge.filter(|&n| n > 0), |d, n| {
                    d.child(
                        div()
                            .px(zpx(6.))
                            .py(zpx(1.))
                            .rounded_full()
                            .bg(c(t.accent).opacity(0.16))
                            .text_size(zpx(11.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.accent))
                            .child(n.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if this.automations.tab != target {
                        this.automations.tab = target;
                        this.automations.tab_gen = this.automations.tab_gen.wrapping_add(1);
                        cx.notify();
                    }
                }))
        };

        let header = div()
            .flex_none()
            .pt(zpx(48.))
            .px(zpx(28.))
            .pb(zpx(16.))
            .border_b_1()
            .border_color(c(t.border).opacity(0.5))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(4.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(8.))
                            .child(
                                div()
                                    .text_color(c(t.accent))
                                    .child(Icon::Timer.el(zpx(18.))),
                            )
                            .child(
                                div()
                                    .text_size(zpx(18.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .child("Automations"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(zpx(12.5))
                            .text_color(c(t.text_muted))
                            .child(match tab {
                                AutomationsTab::ReviewQueue => {
                                    "Finished automation runs to check, then keep or follow up."
                                }
                                AutomationsTab::Schedules => {
                                    "Prompts that run on a schedule or on demand, with full access."
                                }
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(10.))
                    .child(
                        div()
                            .p(zpx(3.))
                            .rounded(r_md())
                            .bg(c(t.floating))
                            .border_1()
                            .border_color(c(t.border).opacity(0.45))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(2.))
                            .child(seg_btn(
                                "auto-tab-queue",
                                "Runs".into(),
                                Some(unread_count),
                                tab == AutomationsTab::ReviewQueue,
                                AutomationsTab::ReviewQueue,
                            ))
                            .child(seg_btn(
                                "auto-tab-schedules",
                                "Schedules".into(),
                                (total_schedules > 0).then_some(total_schedules),
                                tab == AutomationsTab::Schedules,
                                AutomationsTab::Schedules,
                            )),
                    )
                    .child(
                        icon_button("auto-refresh-btn", Icon::Reload, t).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.load_automations(cx);
                            },
                        )),
                    )
                    .child(
                        button("auto-new-btn", "", ButtonKind::Primary, true, t)
                            .pl(zpx(8.))
                            .pr(zpx(12.))
                            .child(div().mr(zpx(6.)).child(Icon::Plus.el(zpx(14.))))
                            .child("New Automation")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.open_new_automation_modal(None, window, cx);
                            })),
                    ),
            );

        let error_banner = self.automations.error.clone().map(|msg| {
            div()
                .flex_none()
                .mx(zpx(28.))
                .mt(zpx(12.))
                .px(zpx(12.))
                .py(zpx(8.))
                .rounded(r_md())
                .bg(c(t.danger).opacity(0.12))
                .border_1()
                .border_color(c(t.danger).opacity(0.35))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(zpx(12.5))
                        .text_color(c(t.danger))
                        .child(msg),
                )
                .child(
                    icon_button("auto-err-dismiss", Icon::Close, t).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.automations.error = None;
                            cx.notify();
                        },
                    )),
                )
        });

        let has_enabled_schedule =
            self.automations.entries.iter().any(|e| {
                e.config.enabled && e.config.schedule.kind != AutomationScheduleKind::Manual
            });
        let show_daemon_banner = self.automations.daemon_supported
            && !self.automations.daemon_running
            && !self.automations.daemon_dismissed
            && has_enabled_schedule;
        let daemon_enabling = self.automations.daemon_enabling;
        let daemon_banner = show_daemon_banner.then(|| {
            div()
                .flex_none()
                .mx(zpx(28.))
                .mt(zpx(12.))
                .px(zpx(14.))
                .py(zpx(9.))
                .rounded(r_md())
                .bg(c(t.surface))
                .border_1()
                .border_color(c(t.border).opacity(0.65))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.))
                        .child(
                            div()
                                .text_color(c(t.accent))
                                .child(Icon::Info.el(zpx(14.))),
                        )
                        .child(
                            div()
                                .text_size(zpx(12.5))
                                .text_color(c(t.text_muted))
                                .child("Background daemon is off — schedules only fire while Keel is open."),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(6.))
                        .child(
                            button(
                                "auto-enable-daemon",
                                if daemon_enabling {
                                    "Starting…"
                                } else {
                                    "Enable Background Daemon"
                                },
                                ButtonKind::Secondary,
                                !daemon_enabling,
                                t,
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if !daemon_enabling {
                                    this.enable_background_daemon(cx);
                                }
                            })),
                        )
                        .child(
                            icon_button("auto-daemon-dismiss", Icon::Close, t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.automations.daemon_dismissed = true;
                                    cx.notify();
                                }),
                            ),
                        ),
                )
        });

        let reduced = self.reduced();
        let tab_gen = self.automations.tab_gen;
        let body: AnyElement = match tab {
            AutomationsTab::ReviewQueue => self.render_review_queue_tab(t, window, cx),
            AutomationsTab::Schedules => self.render_schedules_tab(t, cx),
        };
        let animated_body = crate::motion::appear(
            div().size_full().child(body),
            ("auto-tab-body", tab_gen as usize),
            crate::motion::FAST,
            6.,
            reduced,
        );

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(t.window))
            .child(header)
            .children(daemon_banner)
            .children(error_banner)
            .child(div().flex_1().min_h_0().child(animated_body))
            .into_any_element()
    }

    /// The run's output rendered by the chat transcript's own markdown
    /// renderer (`transcript::render_row`), so bold, bullets, code and links
    /// look like they do in chat and the text is selectable.
    fn render_run_markdown(
        &mut self,
        run_id: &str,
        text: &str,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use std::rc::Rc;
        let message_id = format!("auto-out-{run_id}");
        let born = std::time::Instant::now();
        let items: Vec<crate::transcript::TranscriptRowItem> =
            crate::markdown::parse_markdown_blocks(&message_id, text)
                .into_iter()
                .map(|block| crate::transcript::TranscriptRowItem {
                    message_id: message_id.clone(),
                    role: "assistant".into(),
                    block,
                    born,
                    enter: None,
                    leaving: None,
                })
                .collect();
        let dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let syntax = keel_theme::resolve_syntax_theme(self.state.ui_settings.theme, dark);
        let weak = cx.entity().downgrade();
        let rc = crate::transcript::RowContext {
            tokens: t,
            syntax,
            reduced: self.reduced(),
            diagram_menu: None,
            diagram_menu_ix: 0,
            diagram_menu_keyboard: false,
            toggles: Rc::new(self.fold_toggles.clone()),
            copied: self.copied.as_ref().map(|(id, _)| id.clone()),
            copied_at: self.copied.as_ref().map(|(_, at)| *at),
            on_action: Rc::new(move |action, cx| {
                let _ = weak.update(cx, |view, cx| match action {
                    crate::transcript::RowAction::Toggle { row_id } => view.toggle_row(&row_id, cx),
                    crate::transcript::RowAction::Copy { row_id, content } => {
                        view.copy_code(row_id, content, cx)
                    }
                    crate::transcript::RowAction::OpenImage { path } => {
                        view.open_lightbox(super::Lightbox::single_image(path.into()), cx)
                    }
                    crate::transcript::RowAction::OpenImageGallery { paths, index } => {
                        let resolved = paths.iter().map(|p| view.resolve_image_path(p)).collect();
                        view.open_image_gallery(resolved, index, cx);
                    }
                    crate::transcript::RowAction::OpenUrl { url } => cx.open_url(&url),
                    _ => {}
                });
            }),
            order: 0,
            choice_turn: None,
            merges: Rc::new(Default::default()),
            mr_fetches: Rc::new(Default::default()),
            armed_runs: Rc::new(Default::default()),
            run_at: None,
            step_from: None,
            tool_from: Rc::new(Default::default()),
            muted: false,
            now: born,
            now_ms: crate::trace_view::now_ms(),
            clock_epoch: self.clock_epoch,
            viewport_h: f32::from(window.viewport_size().height),
            open_lines: Rc::new(Default::default()),
            row_heights: Rc::new(std::cell::RefCell::new(Default::default())),
            prose_max_w: crate::transcript::prose_max_w(),
            column_w: crate::transcript::prose_max_w(),
            bubble_max_w: None,
            probe: None,
            plan_running: false,
            plan_cards: Rc::new(Default::default()),
            subagent_info: Rc::new(Default::default()),
            bubble_menu: false,
            bot_theme: None,
            bot_messages: Rc::new(Default::default()),
            mention_bots: Rc::new(Default::default()),
            bot_avatars: Rc::new(Default::default()),
            plain_thinking: false,
        };
        let mut col = div().w_full().min_w_0().flex().flex_col();
        for (ix, item) in items.iter().enumerate() {
            let prev = ix.checked_sub(1).map(|p| &items[p]);
            col = col.child(crate::transcript::render_row(ix, item, prev, &rc));
        }
        col.into_any_element()
    }

    fn render_review_queue_tab(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = AppState::now_ms();
        let reduced = self.reduced();
        let show_archived = self.automations.show_archived;
        let runs: Vec<ChatItem> = self
            .state
            .automation_runs(show_archived)
            .into_iter()
            .cloned()
            .collect();

        if let Some(ref sel) = self.automations.selected_run_chat_id {
            if !runs.iter().any(|r| &r.id == sel) {
                self.automations.selected_run_chat_id = runs.first().map(|r| r.id.clone());
            }
        } else if let Some(first) = runs.first() {
            self.automations.selected_run_chat_id = Some(first.id.clone());
        }

        let selected_id = self.automations.selected_run_chat_id.clone();
        let selected_run = selected_id
            .as_deref()
            .and_then(|id| runs.iter().find(|r| r.id == id))
            .cloned();

        let left_header = div()
            .flex_none()
            .px(zpx(14.))
            .py(zpx(10.))
            .border_b_1()
            .border_color(c(t.border).opacity(0.45))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(zpx(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text_muted))
                    .child(if show_archived {
                        format!("All runs ({})", runs.len())
                    } else {
                        format!("To review ({})", runs.len())
                    }),
            )
            .child(
                div()
                    .id("auto-toggle-archived")
                    .px(zpx(8.))
                    .py(zpx(3.))
                    .rounded(r_sm())
                    .cursor_pointer()
                    .text_size(zpx(11.5))
                    .text_color(c(if show_archived {
                        t.accent
                    } else {
                        t.text_muted
                    }))
                    .when(show_archived, |d| d.bg(c(t.accent).opacity(0.12)))
                    .when(!show_archived, |d| d.hover_fade(c(t.hover), None))
                    .child(if show_archived {
                        "Hide archived"
                    } else {
                        "Show archived"
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.automations.show_archived = !this.automations.show_archived;
                        cx.notify();
                    })),
            );

        let left_list: AnyElement = if runs.is_empty() {
            div()
                .flex_1()
                .p(zpx(24.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(zpx(12.5))
                .text_color(c(t.text_faint))
                .child(if show_archived {
                    "No runs yet"
                } else {
                    "Nothing waiting"
                })
                .into_any_element()
        } else {
            div()
                .id("auto-queue-scroll")
                .track_scroll(&self.automations.queue_scroll)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(zpx(8.))
                .flex()
                .flex_col()
                .gap(zpx(4.))
                .children(runs.iter().map(|run| {
                    let is_sel = selected_id.as_deref() == Some(run.id.as_str());
                    let src = run.automation_source.as_ref();
                    let name = src
                        .map(|s| s.automation_name.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| run.title.clone());
                    let archived =
                        src.is_some_and(|s| s.review_state == AutomationReviewState::Archived);
                    let disp = keel_proto::display_status(run.status, run.last_seen_at, now);
                    let cid = run.id.clone();
                    // Same source as the detail: once the selected run's detail
                    // has loaded, its assistant messages win over the preview.
                    let detail_msgs: &[String] =
                        if selected_id.as_deref() == Some(run.id.as_str()) {
                            &self.automations.run_detail.assistant_messages
                        } else {
                            &[]
                        };
                    let latest = markdown_plain_line(&run_output_text(
                        detail_msgs,
                        &run.last_message_preview,
                    ));
                    let preview = if latest.is_empty() {
                        match disp {
                            keel_proto::DisplayStatus::Running => "Running…".to_string(),
                            keel_proto::DisplayStatus::AwaitingInput => {
                                "Waiting for your reply".to_string()
                            }
                            _ => "Open to see the result".to_string(),
                        }
                    } else {
                        latest
                    };

                    div()
                        .id(ElementId::Name(format!("auto-run-{}", run.id).into()))
                        .p(zpx(10.))
                        .rounded(r_md())
                        .cursor_pointer()
                        .border_1()
                        .border_color(if is_sel {
                            c(t.border).opacity(0.75)
                        } else {
                            gpui::transparent_black()
                        })
                        .when(is_sel, |d| d.bg(c(t.selected)))
                        .when(!is_sel, |d| d.hover_fade(c(t.hover), None))
                        .active(|s| s.opacity(0.82))
                        .when(archived, |d| d.opacity(0.65))
                        .flex()
                        .flex_col()
                        .gap(zpx(4.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(zpx(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(zpx(6.))
                                        .child(static_state_dot(disp, t))
                                        .child(
                                            div()
                                                .flex_1()
                                                .truncate()
                                                .text_size(zpx(13.))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(c(t.text))
                                                .child(name),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(zpx(11.))
                                        .text_color(c(t.text_faint))
                                        .child(relative_time(now, run.last_message_at)),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(zpx(12.))
                                .text_color(c(t.text_muted))
                                .child(if archived {
                                    format!("Archived · {preview}")
                                } else {
                                    preview
                                }),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.automations.selected_run_chat_id = Some(cid.clone());
                            this.automations.run_menu = false;
                            cx.notify();
                        }))
                }))
                .into_any_element()
        };

        let right_pane: AnyElement = match selected_run {
            None => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(zpx(10.))
                .child(
                    div()
                        .text_color(c(t.text_faint))
                        .child(Icon::Check.el(zpx(22.))),
                )
                .child(
                    div()
                        .text_size(zpx(14.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .child("Nothing to review"),
                )
                .child(
                    div()
                        .text_size(zpx(12.5))
                        .text_color(c(t.text_muted))
                        .child("Finished automation runs to check, then keep or follow up."),
                )
                .child(
                    button(
                        "auto-goto-schedules",
                        "View Schedules",
                        ButtonKind::Secondary,
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.automations.tab = AutomationsTab::Schedules;
                        this.automations.tab_gen = this.automations.tab_gen.wrapping_add(1);
                        cx.notify();
                    })),
                )
                .into_any_element(),
            Some(run) => {
                self.refresh_run_detail_if_needed(&run, cx);
                let detail = self.automations.run_detail.clone();
                let src = run.automation_source.clone();
                let auto_id = src
                    .as_ref()
                    .map(|s| s.automation_id.clone())
                    .unwrap_or_default();
                let mode = src
                    .as_ref()
                    .map(|s| s.execution_mode)
                    .unwrap_or(AutomationExecutionMode::Workspace);
                let is_archived = src
                    .as_ref()
                    .is_some_and(|s| s.review_state == AutomationReviewState::Archived);
                // The git numbers are the working tree's diff against HEAD in the
                // run's folder. They only describe this run when it had its own
                // worktree; a direct run in a shared checkout would show every
                // uncommitted change in the repo, so they are hidden there.
                let is_worktree = mode == AutomationExecutionMode::Worktree
                    || src.as_ref().is_some_and(|s| s.worktree_branch.is_some());
                let branch = if is_worktree {
                    src.as_ref()
                        .and_then(|s| s.worktree_branch.clone())
                        .or(detail.git_branch.clone())
                } else {
                    None
                };
                let show_diff = is_worktree && detail.git_files > 0;
                let disp = keel_proto::display_status(run.status, run.last_seen_at, now);
                let (state_label, _, state_text) = run_state(disp, t);
                let folder = (!run.cwd.is_empty() && !run.cwd.contains("/scratch"))
                    .then(|| {
                        std::path::Path::new(&run.cwd)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_string)
                    })
                    .flatten();
                let inspect_id = run.id.clone();
                let promote_id = run.id.clone();
                let archive_id = run.id.clone();
                let rerun_auto_id = auto_id.clone();

                // `…` menu: the secondary actions, in one place.
                let run_menu = self
                    .menu_phase("auto-run-menu", self.automations.run_menu, cx)
                    .map(|leaving| {
                        let mut items: Vec<AnyElement> = vec![
                            menu_action(
                                "auto-run-menu-inspect",
                                Icon::Terminal.el(zpx(14.)),
                                false,
                                t,
                            )
                            .child("Inspect transcript")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.automations.run_menu = false;
                                this.close_pages();
                                this.state.open_or_focus_tab(&inspect_id);
                                cx.notify();
                            }))
                            .into_any_element(),
                        ];
                        if !rerun_auto_id.is_empty() {
                            items.push(
                                menu_action(
                                    "auto-run-menu-rerun",
                                    Icon::Reload.el(zpx(14.)),
                                    false,
                                    t,
                                )
                                .child("Re-run")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.automations.run_menu = false;
                                    this.run_automation_now(rerun_auto_id.clone(), cx);
                                }))
                                .into_any_element(),
                            );
                        }
                        if !is_archived {
                            items.push(menu_separator(t).into_any_element());
                            items.push(
                                menu_action(
                                    "auto-run-menu-archive",
                                    Icon::Archive.el(zpx(14.)),
                                    false,
                                    t,
                                )
                                .child(if is_worktree {
                                    "Archive & clean worktree"
                                } else {
                                    "Archive"
                                })
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.automations.run_menu = false;
                                    this.set_automation_run_review_state(
                                        archive_id.clone(),
                                        AutomationReviewState::Archived,
                                        false,
                                        cx,
                                    );
                                }))
                                .into_any_element(),
                            );
                        }
                        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                            this.note_menu_dismissed("auto-run-menu");
                            this.automations.run_menu = false;
                            cx.notify();
                        });
                        trigger_menu_below_right(
                            "auto-run-menu",
                            t,
                            208.,
                            leaving,
                            reduced,
                            dismiss,
                            items,
                        )
                    });

                // Status line: state first, then only facts that apply to this run.
                let mut facts: Vec<AnyElement> = vec![
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(6.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(state_text)
                        .child(run_state_dot(disp, &run.id, t, reduced))
                        .child(state_label)
                        .into_any_element(),
                ];
                if detail.tool_calls > 0 {
                    facts.push(
                        div()
                            .child(format!(
                                "{} {}",
                                detail.tool_calls,
                                if detail.tool_calls == 1 {
                                    "tool call"
                                } else {
                                    "tool calls"
                                }
                            ))
                            .into_any_element(),
                    );
                }
                if let Some(name) = folder {
                    facts.push(div().child(name).into_any_element());
                }
                if let Some(br) = branch {
                    facts.push(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(4.))
                            .font_family(MONO)
                            .text_size(zpx(11.5))
                            .child(Icon::Branch.el(zpx(11.)))
                            .child(br)
                            .into_any_element(),
                    );
                }
                if show_diff {
                    facts.push(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(5.))
                            .font_family(MONO)
                            .text_size(zpx(11.5))
                            .child(
                                div()
                                    .text_color(c(t.success))
                                    .child(format!("+{}", detail.git_additions)),
                            )
                            .child(
                                div()
                                    .text_color(c(t.danger))
                                    .child(format!("-{}", detail.git_deletions)),
                            )
                            .child(div().text_color(c(t.text_faint)).child(format!(
                                "· {} {}",
                                detail.git_files,
                                if detail.git_files == 1 {
                                    "file"
                                } else {
                                    "files"
                                }
                            )))
                            .into_any_element(),
                    );
                }
                let mut status_line = div()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(zpx(8.))
                    .text_size(zpx(12.5))
                    .text_color(c(t.text_muted));
                for (i, fact) in facts.into_iter().enumerate() {
                    if i > 0 {
                        status_line = status_line.child(
                            div()
                                .text_color(c(t.text_faint))
                                .child("·")
                                .into_any_element(),
                        );
                    }
                    status_line = status_line.child(fact);
                }

                // Title-line actions: a matching pair of icon buttons on the
                // right end, Continue in Chat then `…` (last).
                let title_actions = div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .child(
                        icon_button("auto-run-promote", Icon::Comment, t)
                            .tooltip(move |_, cx| {
                                cx.new(|_| {
                                    crate::view::dotify_ui::Tip::new("Continue in Chat", t)
                                })
                                .into()
                            })
                            .tooltip_show_delay(crate::view::tooltip::delay())
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.set_automation_run_review_state(
                                        promote_id.clone(),
                                        AutomationReviewState::Promoted,
                                        true,
                                        cx,
                                    );
                                },
                            )),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .child(icon_button("auto-run-more", Icon::Ellipsis, t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    if this.menu_just_dismissed("auto-run-menu") {
                                        return;
                                    }
                                    this.automations.run_menu = !this.automations.run_menu;
                                    cx.notify();
                                }),
                            ))
                            .children(run_menu),
                    );

                // Output: the same text the list preview shows (assistant
                // messages once loaded, else the preview), so they agree.
                let output_text =
                    run_output_text(&detail.assistant_messages, &run.last_message_preview);
                let has_output = !output_text.is_empty();
                // Plain muted text: no loader here (the one loader is in the status line).
                let note_row = |text: String| -> AnyElement {
                    div()
                        .w_full()
                        .px(zpx(14.))
                        .py(zpx(10.))
                        .rounded(r_md())
                        .bg(c(t.surface))
                        .border_1()
                        .border_color(c(t.border).opacity(0.55))
                        .text_size(zpx(13.))
                        .text_color(c(t.text_muted))
                        .child(text)
                        .into_any_element()
                };
                let result_card = |label: &'static str, body: AnyElement| -> AnyElement {
                    div()
                        .w_full()
                        .p(zpx(16.))
                        .rounded(r_lg())
                        .bg(c(t.surface))
                        .border_1()
                        .border_color(c(t.border).opacity(0.55))
                        .flex()
                        .flex_col()
                        .gap(zpx(10.))
                        .child(
                            div()
                                .text_size(zpx(12.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(t.text_muted))
                                .child(label),
                        )
                        .child(body)
                        .into_any_element()
                };
                let output: AnyElement = if has_output {
                    let body = self.render_run_markdown(&run.id, &output_text, t, window, cx);
                    result_card(
                        if disp == keel_proto::DisplayStatus::Running {
                            "Latest output"
                        } else {
                            "Result"
                        },
                        body,
                    )
                } else if disp == keel_proto::DisplayStatus::Running {
                    note_row(if detail.tool_calls > 0 {
                        format!(
                            "Working… {} so far",
                            if detail.tool_calls == 1 {
                                "1 tool call".to_string()
                            } else {
                                format!("{} tool calls", detail.tool_calls)
                            }
                        )
                    } else {
                        "Starting up…".to_string()
                    })
                } else if disp == keel_proto::DisplayStatus::AwaitingInput {
                    note_row(
                        "The agent asked you something. Continue in Chat to answer.".to_string(),
                    )
                } else if detail.loading {
                    note_row("Loading result…".to_string())
                } else {
                    note_row("No output was recorded for this run.".to_string())
                };

                div()
                    .id("auto-detail-scroll")
                    .track_scroll(&self.automations.detail_scroll)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .p(zpx(24.))
                    .flex()
                    .flex_col()
                    .gap(zpx(12.))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(zpx(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(zpx(16.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .child(run.title.clone()),
                            )
                            .child(title_actions),
                    )
                    .child(status_line)
                    .child(div().pt(zpx(4.)).child(output))
                    .into_any_element()
            }
        };

        div()
            .size_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .w(zpx(320.))
                    .flex_none()
                    .h_full()
                    .border_r_1()
                    .border_color(c(t.border).opacity(0.5))
                    .flex()
                    .flex_col()
                    .child(left_header)
                    .child(left_list),
            )
            .child(right_pane)
            .into_any_element()
    }

    fn render_schedules_tab(&mut self, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let now = AppState::now_ms();
        let reduced = self.reduced();
        let entries = self.automations.entries.clone();
        let running_id = self.automations.running_id.clone();

        if entries.is_empty() {
            let templates = starter_templates();
            return div()
                .id("auto-empty-scroll")
                .track_scroll(&self.automations.list_scroll)
                .size_full()
                .overflow_y_scroll()
                .px(zpx(28.))
                .py(zpx(24.))
                .flex()
                .flex_col()
                .gap(zpx(20.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(zpx(6.))
                        .child(
                            div()
                                .text_size(zpx(15.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(t.text))
                                .child("Start with a template"),
                        )
                        .child(
                            div()
                                .text_size(zpx(13.))
                                .text_color(c(t.text_muted))
                                .child("Pick a starter automation below or create your own from scratch. Runs happen locally via Keel's engine and land in your Review Queue."),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(zpx(12.))
                        .children(templates.into_iter().map(|tpl| {
                            let tpl_clone = tpl.clone();
                            let tpl_icon = match tpl.mode {
                                AutomationExecutionMode::Worktree => Icon::Branch,
                                _ if !tpl.needs_workspace => Icon::Sparkle,
                                _ => Icon::Timer,
                            };
                            div()
                                .id(ElementId::Name(format!("auto-tpl-{}", tpl.id).into()))
                                .w(zpx(320.))
                                .p(zpx(16.))
                                .rounded(r_lg())
                                .bg(c(t.surface))
                                .border_1()
                                .border_color(c(t.border).opacity(0.55))
                                .cursor_pointer()
                                .hover(|s| s.border_color(c(t.accent).opacity(0.45)))
                                .hover_fade(c(t.hover), None)
                                .active(|s| s.opacity(0.78))
                                .flex()
                                .flex_col()
                                .gap(zpx(8.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(zpx(8.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(zpx(7.))
                                                .child(
                                                    div()
                                                        .size(zpx(22.))
                                                        .rounded(r_sm())
                                                        .bg(c(t.accent).opacity(0.12))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .text_color(c(t.accent))
                                                        .child(tpl_icon.el(zpx(12.))),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(zpx(14.))
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .text_color(c(t.text))
                                                        .child(tpl.name),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .px(zpx(7.))
                                                .py(zpx(2.))
                                                .rounded(r_sm())
                                                .bg(c(t.hover))
                                                .text_size(zpx(11.))
                                                .text_color(c(t.text_muted))
                                                .child(tpl.mode.label()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(zpx(12.5))
                                        .line_height(zpx(18.))
                                        .text_color(c(t.text_muted))
                                        .child(tpl.tagline),
                                )
                                .child(
                                    div()
                                        .text_size(zpx(11.5))
                                        .text_color(c(t.text_faint))
                                        .child(format!("{} · {}", tpl.schedule_kind.label(), tpl.time)),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.open_new_automation_modal(Some(&tpl_clone), window, cx);
                                }))
                        })),
                )
                .into_any_element();
        }

        // One `…` menu at a time; its phase is read once, then the owning row draws it.
        let menu_open = self.automations.row_menu.is_some();
        let menu_owner = self.automations.row_menu_owner.clone();
        let menu_phase = if menu_owner.is_some() {
            self.menu_phase("auto-row-menu", menu_open, cx)
        } else {
            None
        };

        div()
            .id("auto-list-scroll")
            .track_scroll(&self.automations.list_scroll)
            .size_full()
            .overflow_y_scroll()
            .px(zpx(28.))
            .py(zpx(20.))
            .flex()
            .flex_col()
            .gap(zpx(10.))
            .children(entries.into_iter().map(|entry| {
                let cfg = entry.config.clone();
                let is_running = running_id.as_deref() == Some(cfg.id.as_str())
                    || entry.running_chat_id.is_some();
                let space_label = if !cfg.space_id.is_empty() {
                    self.state
                        .spaces
                        .get(&cfg.space_id)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| "Workspace".to_string())
                } else if !cfg.cwd.is_empty() {
                    std::path::Path::new(&cfg.cwd)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&cfg.cwd)
                        .to_string()
                } else {
                    "No project".to_string()
                };
                // A manual-only automation has no next run; its schedule line already says so.
                let next_label = entry
                    .next_run_at
                    .map(|ts| format!("Next {}", relative_time(now, ts)));

                let toggle_cfg = cfg.clone();
                let run_id = cfg.id.clone();
                let mem_id = cfg.id.clone();
                let mem_name = cfg.name.clone();
                let edit_cfg = cfg.clone();
                let del_id = cfg.id.clone();
                let more_id = cfg.id.clone();

                // Play: the one primary action. While a run is live it shows the
                // running dots instead and ignores clicks.
                let play_btn: AnyElement = if is_running {
                    div()
                        .id(ElementId::Name(format!("auto-run-now-{}", cfg.id).into()))
                        .size(zpx(CONTROL_H))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::motion::dot_grid_at(
                            c(t.accent),
                            format!("auto-run-dots-{}", cfg.id),
                            2.,
                            1.,
                            reduced,
                        ))
                        .tooltip(move |_, cx| {
                            cx.new(|_| crate::view::dotify_ui::Tip::new("Running…", t))
                                .into()
                        })
                        .tooltip_show_delay(crate::view::tooltip::delay())
                        .into_any_element()
                } else {
                    icon_button(format!("auto-run-now-{}", cfg.id), Icon::Play, t)
                        .tooltip(move |_, cx| {
                            cx.new(|_| crate::view::dotify_ui::Tip::new("Run now", t))
                                .into()
                        })
                        .tooltip_show_delay(crate::view::tooltip::delay())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.run_automation_now(run_id.clone(), cx);
                        }))
                        .into_any_element()
                };

                // `…` menu: everything that is not "run" or "on/off".
                let row_menu = if menu_owner.as_deref() == Some(cfg.id.as_str()) {
                    menu_phase.map(|leaving| {
                        let items: Vec<AnyElement> = vec![
                            menu_action(
                                format!("auto-menu-edit-{}", cfg.id),
                                Icon::PenLine.el(zpx(14.)),
                                false,
                                t,
                            )
                            .child("Edit")
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.automations.row_menu = None;
                                this.open_edit_automation_modal(&edit_cfg, window, cx);
                            }))
                            .into_any_element(),
                            menu_action(
                                format!("auto-menu-mem-{}", cfg.id),
                                Icon::Brain.el(zpx(14.)),
                                false,
                                t,
                            )
                            .child("Edit memory")
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.automations.row_menu = None;
                                this.open_memory_modal(
                                    mem_id.clone(),
                                    mem_name.clone(),
                                    window,
                                    cx,
                                );
                            }))
                            .into_any_element(),
                            menu_separator(t).into_any_element(),
                            menu_action(
                                format!("auto-menu-del-{}", cfg.id),
                                Icon::Trash.el(zpx(14.)),
                                true,
                                t,
                            )
                            .child("Delete")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.automations.row_menu = None;
                                this.delete_automation_by_id(del_id.clone(), cx);
                            }))
                            .into_any_element(),
                        ];
                        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                            this.note_menu_dismissed("auto-row-menu");
                            this.automations.row_menu = None;
                            cx.notify();
                        });
                        trigger_menu_below_right(
                            "auto-row-menu",
                            t,
                            176.,
                            leaving,
                            reduced,
                            dismiss,
                            items,
                        )
                    })
                } else {
                    None
                };

                div()
                    .id(ElementId::Name(format!("auto-card-{}", cfg.id).into()))
                    .p(zpx(16.))
                    .rounded(r_lg())
                    .bg(c(t.surface))
                    .border_1()
                    .border_color(c(t.border).opacity(0.55))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(zpx(6.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(8.))
                                    .child(
                                        div()
                                            .text_size(zpx(14.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(c(if cfg.enabled {
                                                t.text
                                            } else {
                                                t.text_muted
                                            }))
                                            .child(cfg.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px(zpx(7.))
                                            .py(zpx(2.))
                                            .rounded(r_sm())
                                            .bg(c(t.floating))
                                            .text_size(zpx(11.))
                                            .text_color(c(t.text_muted))
                                            .child(space_label),
                                    )
                                    .when(entry.unread_count > 0, |d| {
                                        d.child(
                                            div()
                                                .px(zpx(7.))
                                                .py(zpx(2.))
                                                .rounded_full()
                                                .bg(c(t.accent).opacity(0.15))
                                                .text_size(zpx(11.))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(c(t.accent))
                                                .child(format!("{} to review", entry.unread_count)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zpx(12.5))
                                    .text_color(c(t.text_muted))
                                    .child(cfg.prompt.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(10.))
                                    .text_size(zpx(11.5))
                                    .text_color(c(t.text_faint))
                                    .child(cfg.schedule.summary())
                                    .when_some(next_label, |d, label| d.child("·").child(label)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .child(play_btn)
                            .child(
                                toggle(format!("auto-tog-{}", cfg.id), cfg.enabled, t).on_click(
                                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.toggle_automation_enabled(toggle_cfg.clone(), cx);
                                    }),
                                ),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex_none()
                                    .child(
                                        icon_button(
                                            format!("auto-more-{}", cfg.id),
                                            Icon::Ellipsis,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                                if this.menu_just_dismissed("auto-row-menu") {
                                                    return;
                                                }
                                                if this.automations.row_menu.as_deref()
                                                    == Some(more_id.as_str())
                                                {
                                                    this.automations.row_menu = None;
                                                } else {
                                                    this.automations.row_menu_owner =
                                                        Some(more_id.clone());
                                                    this.automations.row_menu =
                                                        Some(more_id.clone());
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .children(row_menu),
                            )
                    )
            }))
            .into_any_element()
    }

    pub(super) fn render_automation_modal_overlay(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.automations.draft.as_ref()?;
        self.refresh_schedule_preview_if_needed(cx);
        let reduced = self.reduced();
        let modal_gen = self.automations.modal_gen;
        let draft = self.automations.draft.as_ref()?;

        let is_edit = draft.editing_id.is_some();
        let name_input = draft.name_input.clone();
        let prompt_input = draft.prompt_input.clone();
        let time_input = draft.time_input.clone();
        let cron_input = draft.cron_input.clone();
        let schedule_kind = draft.schedule_kind;
        let weekday = draft.weekday;
        let missed_policy = draft.missed_policy;
        let execution_mode = draft.execution_mode;
        let memory = draft.memory;
        let selected_space_id = draft.space_id.clone();
        let saving = draft.saving;
        let error = draft.error.clone();
        let preview_runs = draft.preview_runs.clone();
        let preview_error = draft.preview_error.clone();
        let open_select = draft.open_select;
        let closing_select = draft.closing_select;
        let select_gen = draft.select_gen;
        let select_scroll = draft.select_scroll.clone();

        let editor = super::editor_style(t);
        name_input.update(cx, |s, _| s.set_editor_style(editor.clone()));
        prompt_input.update(cx, |s, _| s.set_editor_style(editor.clone()));
        time_input.update(cx, |s, _| s.set_editor_style(editor.clone()));
        cron_input.update(cx, |s, _| s.set_editor_style(editor));

        let spaces: Vec<(String, String, String)> = self
            .state
            .spaces
            .values()
            .filter(|s| {
                !s.tombstoned
                    && !s.path.is_empty()
                    && !s.name.eq_ignore_ascii_case("no project")
                    && !s.path.ends_with("/scratch")
            })
            .map(|s| (s.id.clone(), s.name.clone(), s.path.clone()))
            .collect();

        let name_focused =
            gpui::Focusable::focus_handle(name_input.read(cx), cx).is_focused(window);
        let prompt_focused =
            gpui::Focusable::focus_handle(prompt_input.read(cx), cx).is_focused(window);

        let needs_time = matches!(
            schedule_kind,
            AutomationScheduleKind::Daily
                | AutomationScheduleKind::Weekdays
                | AutomationScheduleKind::Weekly
        );
        let needs_cron = schedule_kind == AutomationScheduleKind::Cron;

        let card = div()
            .id(("auto-modal-card", modal_gen as usize))
            .w(zpx(520.))
            .max_w(gpui::relative(0.92))
            .rounded(r_lg())
            .bg(c(t.floating))
            .border_1()
            .border_color(c(t.border))
            .floating_surface(t)
            .shadow_2xl()
            .p(zpx(22.))
            .flex()
            .flex_col()
            .gap(zpx(14.))
            .cursor_default()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.close_automation_select(cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(8.))
                            .child(
                                div()
                                    .size(zpx(24.))
                                    .rounded(r_sm())
                                    .bg(c(t.accent).opacity(0.14))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(c(t.accent))
                                    .child(Icon::Timer.el(zpx(13.))),
                            )
                            .child(
                                div()
                                    .text_size(zpx(15.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .child(if is_edit {
                                        "Edit Automation"
                                    } else {
                                        "New Automation"
                                    }),
                            ),
                    )
                    .child(icon_button("auto-modal-close", Icon::Close, t).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.automations.draft = None;
                            cx.notify();
                        }),
                    )),
            )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(zpx(5.))
                            .child(
                                div()
                                    .text_size(zpx(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text_muted))
                                    .child("Name"),
                            )
                            .child(
                                div()
                                    .h(zpx(34.))
                                    .px(zpx(10.))
                                    .rounded(r_md())
                                    .border_1()
                                    .border_color(c(if name_focused { t.accent } else { t.border }))
                                    .bg(c(t.window))
                                    .flex()
                                    .items_center()
                                    .child(div().w_full().child(name_input)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(zpx(5.))
                            .child(
                                div()
                                    .text_size(zpx(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text_muted))
                                    .child("Instructions"),
                            )
                            .child(
                                div()
                                    .min_h(zpx(42.))
                                    .px(zpx(10.))
                                    .py(zpx(8.))
                                    .rounded(r_md())
                                    .border_1()
                                    .border_color(c(if prompt_focused {
                                        t.accent
                                    } else {
                                        t.border
                                    }))
                                    .bg(c(t.window))
                                    .flex()
                                    .items_center()
                                    .child(div().w_full().child(prompt_input)),
                            ),
                    )
                    .child({
                        let is_open = open_select == Some(AutomationSelect::Workspace);
                        let is_closing = matches!(closing_select, Some((AutomationSelect::Workspace, _)));
                        let show_menu = is_open || is_closing;
                        let menu_gen = match closing_select {
                            Some((AutomationSelect::Workspace, g)) if !is_open => g,
                            _ => select_gen,
                        };
                        let selected_label = if selected_space_id.is_empty() {
                            "No project".to_string()
                        } else {
                            spaces
                                .iter()
                                .find(|(id, _, _)| id == &selected_space_id)
                                .map(|(_, name, _)| name.clone())
                                .unwrap_or_else(|| "Workspace".to_string())
                        };
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(zpx(5.))
                            .child(
                                div()
                                    .text_size(zpx(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text_muted))
                                    .child("Workspace"),
                            )
                            .child(
                                div()
                                    .id("auto-select-workspace")
                                    .h(zpx(34.))
                                    .px(zpx(10.))
                                    .rounded(r_md())
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if is_open {
                                        c(t.accent)
                                    } else {
                                        c(t.border)
                                    })
                                    .bg(c(t.window))
                                    .hover_fade(c(t.hover), None)
                                    .active(|s| s.opacity(0.8))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(zpx(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(zpx(7.))
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_color(c(t.text_faint))
                                                    .child(Icon::Folder.el(zpx(13.))),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(zpx(13.))
                                                    .text_color(c(t.text))
                                                    .child(selected_label),
                                            ),
                                    )
                                    .child(animated_chevron(
                                        ("auto-ws-chev", menu_gen as usize),
                                        is_open,
                                        is_closing,
                                        menu_gen,
                                        t,
                                        reduced,
                                    ))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_automation_select(
                                            AutomationSelect::Workspace,
                                            cx,
                                        );
                                    })),
                            )
                            .when(show_menu, |d| {
                                let menu = div()
                                    .id(("auto-ws-menu", select_gen as usize))
                                    .track_scroll(&select_scroll)
                                    .w_full()
                                    .max_h(zpx(220.))
                                    .overflow_y_scroll()
                                    .p(zpx(4.))
                                    .rounded(r_md())
                                    .bg(c(t.floating))
                                    .border_1()
                                    .border_color(c(t.border))
                                    .floating_surface(t)
                                    .shadow_xl()
                                    .flex()
                                    .flex_col()
                                    .gap(zpx(2.))
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    .child({
                                        let active = selected_space_id.is_empty();
                                        div()
                                            .id("auto-ws-opt-none")
                                            .px(zpx(8.))
                                            .py(zpx(6.))
                                            .rounded(r_sm())
                                            .cursor_pointer()
                                            .when(active, |d| d.bg(c(t.selected)))
                                            .when(!active, |d| d.hover_fade(c(t.hover), None))
                                            .active(|s| s.opacity(0.75))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(zpx(12.5))
                                                    .text_color(c(t.text))
                                                    .child("No project"),
                                            )
                                            .when(active, |d| {
                                                d.child(
                                                    div()
                                                        .text_color(c(t.accent))
                                                        .child(Icon::Check.el(zpx(13.))),
                                                )
                                            })
                                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                                if let Some(d) = this.automations.draft.as_mut() {
                                                    d.space_id.clear();
                                                    d.cwd.clear();
                                                }
                                                this.close_automation_select(cx);
                                            }))
                                    })
                                    .children(spaces.into_iter().map(|(sid, sname, spath)| {
                                        let active = selected_space_id == sid;
                                        let sid_c = sid.clone();
                                        div()
                                            .id(ElementId::Name(format!("auto-ws-opt-{sid}").into()))
                                            .px(zpx(8.))
                                            .py(zpx(6.))
                                            .rounded(r_sm())
                                            .cursor_pointer()
                                            .when(active, |d| d.bg(c(t.selected)))
                                            .when(!active, |d| d.hover_fade(c(t.hover), None))
                                            .active(|s| s.opacity(0.75))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap(zpx(8.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(zpx(12.5))
                                                            .text_color(c(t.text))
                                                            .child(sname),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .font_family(MONO)
                                                            .text_size(zpx(10.5))
                                                            .text_color(c(t.text_faint))
                                                            .child(spath.clone()),
                                                    ),
                                            )
                                            .when(active, |d| {
                                                d.child(
                                                    div()
                                                        .flex_none()
                                                        .text_color(c(t.accent))
                                                        .child(Icon::Check.el(zpx(13.))),
                                                )
                                            })
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, _, cx| {
                                                    if let Some(d) = this.automations.draft.as_mut()
                                                    {
                                                        d.space_id = sid_c.clone();
                                                        d.cwd = spath.clone();
                                                    }
                                                    this.close_automation_select(cx);
                                                },
                                            ))
                                    }));
                                d.child(
                                    gpui::deferred(
                                        div()
                                            .absolute()
                                            .top(zpx(60.))
                                            .left_0()
                                            .right_0()
                                            .child(dropdown_motion(
                                                menu,
                                                ("auto-ws-pop", menu_gen as usize),
                                                is_closing && !is_open,
                                                reduced,
                                            )),
                                    )
                                    .with_priority(2),
                                )
                            })
                    })
                    .child({
                        let is_sched_open = open_select == Some(AutomationSelect::Schedule);
                        let is_sched_closing =
                            matches!(closing_select, Some((AutomationSelect::Schedule, _)));
                        let show_sched = is_sched_open || is_sched_closing;
                        let sched_gen = match closing_select {
                            Some((AutomationSelect::Schedule, g)) if !is_sched_open => g,
                            _ => select_gen,
                        };
                        let is_day_open = open_select == Some(AutomationSelect::Weekday);
                        let is_day_closing =
                            matches!(closing_select, Some((AutomationSelect::Weekday, _)));
                        let show_day = is_day_open || is_day_closing;
                        let day_gen = match closing_select {
                            Some((AutomationSelect::Weekday, g)) if !is_day_open => g,
                            _ => select_gen,
                        };
                        let day_label = keel_proto::automations::weekday_name(weekday);
                        div()
                            .flex()
                            .flex_col()
                            .gap(zpx(6.))
                            .child(
                                div()
                                    .text_size(zpx(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text_muted))
                                    .child("Schedule"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(8.))
                                    .child(
                                        div()
                                            .relative()
                                            .flex_1()
                                            .child(
                                                div()
                                                    .id("auto-select-schedule")
                                                    .h(zpx(34.))
                                                    .px(zpx(10.))
                                                    .rounded(r_md())
                                                    .cursor_pointer()
                                                    .border_1()
                                                    .border_color(if is_sched_open {
                                                        c(t.accent)
                                                    } else {
                                                        c(t.border)
                                                    })
                                                    .bg(c(t.window))
                                                    .hover_fade(c(t.hover), None)
                                                    .active(|s| s.opacity(0.8))
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .justify_between()
                                                    .child(
                                                        div()
                                                            .text_size(zpx(13.))
                                                            .text_color(c(t.text))
                                                            .child(schedule_kind.label()),
                                                    )
                                                    .child(animated_chevron(
                                                        ("auto-sk-chev", sched_gen as usize),
                                                        is_sched_open,
                                                        is_sched_closing,
                                                        sched_gen,
                                                        t,
                                                        reduced,
                                                    ))
                                                    .on_click(cx.listener(
                                                        |this, _: &ClickEvent, _, cx| {
                                                            cx.stop_propagation();
                                                            this.toggle_automation_select(
                                                                AutomationSelect::Schedule,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                            .when(show_sched, |d| {
                                                let menu = div()
                                                    .id(("auto-sk-menu", select_gen as usize))
                                                    .w_full()
                                                    .p(zpx(4.))
                                                    .rounded(r_md())
                                                    .bg(c(t.floating))
                                                    .border_1()
                                                    .border_color(c(t.border))
                                                    .floating_surface(t)
                                                    .shadow_xl()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(zpx(2.))
                                                    .on_click(|_, _, cx| cx.stop_propagation())
                                                    .children(AutomationScheduleKind::ALL.into_iter().map(
                                                        |k| {
                                                            let active = schedule_kind == k;
                                                            div()
                                                                .id(ElementId::Name(
                                                                    format!("auto-sk-opt-{:?}", k)
                                                                        .into(),
                                                                ))
                                                                .px(zpx(8.))
                                                                .py(zpx(6.))
                                                                .rounded(r_sm())
                                                                .cursor_pointer()
                                                                .when(active, |d| {
                                                                    d.bg(c(t.selected))
                                                                })
                                                                .when(!active, |d| {
                                                                    d.hover_fade(c(t.hover), None)
                                                                })
                                                                .active(|s| s.opacity(0.75))
                                                                .flex()
                                                                .flex_row()
                                                                .items_center()
                                                                .justify_between()
                                                                .child(
                                                                    div()
                                                                        .text_size(zpx(12.5))
                                                                        .text_color(c(t.text))
                                                                        .child(k.label()),
                                                                )
                                                                .when(active, |d| {
                                                                    d.child(
                                                                        div()
                                                                            .text_color(c(t.accent))
                                                                            .child(
                                                                                Icon::Check
                                                                                    .el(zpx(13.)),
                                                                            ),
                                                                    )
                                                                })
                                                                .on_click(cx.listener(
                                                                    move |this,
                                                                          _: &ClickEvent,
                                                                          _,
                                                                          cx| {
                                                                        if let Some(d) = this
                                                                            .automations
                                                                            .draft
                                                                            .as_mut()
                                                                        {
                                                                            d.schedule_kind = k;
                                                                        }
                                                                        this.close_automation_select(cx);
                                                                    },
                                                                ))
                                                        },
                                                    ));
                                                d.child(
                                                    gpui::deferred(
                                                        div()
                                                            .absolute()
                                                            .top(zpx(38.))
                                                            .left_0()
                                                            .right_0()
                                                            .child(dropdown_motion(
                                                                menu,
                                                                (
                                                                    "auto-sk-pop",
                                                                    sched_gen as usize,
                                                                ),
                                                                is_sched_closing && !is_sched_open,
                                                                reduced,
                                                            )),
                                                    )
                                                    .with_priority(2),
                                                )
                                            }),
                                    )
                                    .when(schedule_kind == AutomationScheduleKind::Weekly, |d| {
                                        d.child(
                                            div()
                                                .relative()
                                                .w(zpx(128.))
                                                .flex_none()
                                                .child(
                                                    div()
                                                        .id("auto-select-weekday")
                                                        .h(zpx(34.))
                                                        .px(zpx(10.))
                                                        .rounded(r_md())
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .border_color(if is_day_open {
                                                            c(t.accent)
                                                        } else {
                                                            c(t.border)
                                                        })
                                                        .bg(c(t.window))
                                                        .hover_fade(c(t.hover), None)
                                                        .active(|s| s.opacity(0.8))
                                                        .flex()
                                                        .flex_row()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(
                                                            div()
                                                                .text_size(zpx(13.))
                                                                .text_color(c(t.text))
                                                                .child(day_label),
                                                        )
                                                        .child(animated_chevron(
                                                            ("auto-wd-chev", day_gen as usize),
                                                            is_day_open,
                                                            is_day_closing,
                                                            day_gen,
                                                            t,
                                                            reduced,
                                                        ))
                                                        .on_click(cx.listener(
                                                            |this, _: &ClickEvent, _, cx| {
                                                                cx.stop_propagation();
                                                                this.toggle_automation_select(
                                                                    AutomationSelect::Weekday,
                                                                    cx,
                                                                );
                                                            },
                                                        )),
                                                )
                                                .when(show_day, |d| {
                                                    let menu = div()
                                                        .id(("auto-wd-menu", select_gen as usize))
                                                        .w_full()
                                                        .p(zpx(4.))
                                                        .rounded(r_md())
                                                        .bg(c(t.floating))
                                                        .border_1()
                                                        .border_color(c(t.border))
                                                        .floating_surface(t)
                                                        .shadow_xl()
                                                        .flex()
                                                        .flex_col()
                                                        .gap(zpx(2.))
                                                        .on_click(|_, _, cx| cx.stop_propagation())
                                                        .children((0u8..7u8).map(|idx| {
                                                            let active = weekday == idx;
                                                            div()
                                                                .id(ElementId::Name(
                                                                    format!("auto-wd-opt-{idx}")
                                                                        .into(),
                                                                ))
                                                                .px(zpx(8.))
                                                                .py(zpx(5.))
                                                                .rounded(r_sm())
                                                                .cursor_pointer()
                                                                .when(active, |d| {
                                                                    d.bg(c(t.selected))
                                                                })
                                                                .when(!active, |d| {
                                                                    d.hover_fade(c(t.hover), None)
                                                                })
                                                                .flex()
                                                                .flex_row()
                                                                .items_center()
                                                                .justify_between()
                                                                .child(
                                                                    div()
                                                                        .text_size(zpx(12.5))
                                                                        .text_color(c(t.text))
                                                                        .child(
                                                                            keel_proto::automations::weekday_name(idx),
                                                                        ),
                                                                )
                                                                .when(active, |d| {
                                                                    d.child(
                                                                        div()
                                                                            .text_color(c(t.accent))
                                                                            .child(
                                                                                Icon::Check
                                                                                    .el(zpx(13.)),
                                                                            ),
                                                                    )
                                                                })
                                                                .on_click(cx.listener(
                                                                    move |this,
                                                                          _: &ClickEvent,
                                                                          _,
                                                                          cx| {
                                                                        if let Some(d) = this
                                                                            .automations
                                                                            .draft
                                                                            .as_mut()
                                                                        {
                                                                            d.weekday = idx;
                                                                        }
                                                                        this.close_automation_select(cx);
                                                                    },
                                                                ))
                                                        }));
                                                    d.child(
                                                        gpui::deferred(
                                                            div()
                                                                .absolute()
                                                                .top(zpx(38.))
                                                                .left_0()
                                                                .right_0()
                                                                .child(dropdown_motion(
                                                                    menu,
                                                                    (
                                                                        "auto-wd-pop",
                                                                        day_gen as usize,
                                                                    ),
                                                                    is_day_closing && !is_day_open,
                                                                    reduced,
                                                                )),
                                                        )
                                                        .with_priority(2),
                                                    )
                                                }),
                                        )
                                    })
                                    .when(needs_time, |d| {
                                        d.child(
                                            div()
                                                .w(zpx(88.))
                                                .flex_none()
                                                .h(zpx(34.))
                                                .px(zpx(10.))
                                                .rounded(r_md())
                                                .border_1()
                                                .border_color(c(t.border))
                                                .bg(c(t.window))
                                                .flex()
                                                .items_center()
                                                .child(div().w_full().child(time_input)),
                                        )
                                    })
                                    .when(needs_cron, |d| {
                                        d.child(
                                            div()
                                                .w(zpx(164.))
                                                .flex_none()
                                                .h(zpx(34.))
                                                .px(zpx(10.))
                                                .rounded(r_md())
                                                .border_1()
                                                .border_color(c(t.border))
                                                .bg(c(t.window))
                                                .flex()
                                                .items_center()
                                                .child(div().w_full().child(cron_input)),
                                        )
                                    }),
                            )
                            .when(schedule_kind != AutomationScheduleKind::Manual, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(zpx(8.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(zpx(11.5))
                                                .text_color(c(if preview_error.is_some() {
                                                    t.danger
                                                } else {
                                                    t.text_faint
                                                }))
                                                .child(if let Some(ref err) = preview_error {
                                                    format!("Invalid schedule: {err}")
                                                } else if preview_runs.is_empty() {
                                                    "Calculating next runs…".to_string()
                                                } else {
                                                    format!("Next: {}", preview_runs.join(" · "))
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("auto-missed-policy")
                                                .flex_none()
                                                .px(zpx(7.))
                                                .py(zpx(2.))
                                                .rounded(r_sm())
                                                .cursor_pointer()
                                                .bg(c(t.surface))
                                                .border_1()
                                                .border_color(c(t.border).opacity(0.6))
                                                .text_size(zpx(11.))
                                                .text_color(c(t.text_muted))
                                                .hover_fade(c(t.hover), None)
                                                .active(|s| s.opacity(0.75))
                                                .child(missed_policy.label())
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, _, cx| {
                                                        if let Some(d) =
                                                            this.automations.draft.as_mut()
                                                        {
                                                            d.missed_policy = match d.missed_policy
                                                            {
                                                                MissedPolicy::RunOnce => {
                                                                    MissedPolicy::Skip
                                                                }
                                                                MissedPolicy::Skip => {
                                                                    MissedPolicy::RunOnce
                                                                }
                                                            };
                                                        }
                                                        cx.notify();
                                                    },
                                                )),
                                        ),
                                )
                            })
                    })
                    .child({
                        let is_exec_open = open_select == Some(AutomationSelect::ExecutionMode);
                        let is_exec_closing =
                            matches!(closing_select, Some((AutomationSelect::ExecutionMode, _)));
                        let show_exec = is_exec_open || is_exec_closing;
                        let exec_gen = match closing_select {
                            Some((AutomationSelect::ExecutionMode, g)) if !is_exec_open => g,
                            _ => select_gen,
                        };
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(zpx(5.))
                            .child(
                                div()
                                    .text_size(zpx(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text_muted))
                                    .child("Where it runs"),
                            )
                            .child(
                                div()
                                    .id("auto-select-exec")
                                    .h(zpx(34.))
                                    .px(zpx(10.))
                                    .rounded(r_md())
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if is_exec_open {
                                        c(t.accent)
                                    } else {
                                        c(t.border)
                                    })
                                    .bg(c(t.window))
                                    .hover_fade(c(t.hover), None)
                                    .active(|s| s.opacity(0.8))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(zpx(13.))
                                            .text_color(c(t.text))
                                            .child(execution_mode.label()),
                                    )
                                    .child(animated_chevron(
                                        ("auto-em-chev", exec_gen as usize),
                                        is_exec_open,
                                        is_exec_closing,
                                        exec_gen,
                                        t,
                                        reduced,
                                    ))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_automation_select(
                                            AutomationSelect::ExecutionMode,
                                            cx,
                                        );
                                    })),
                            )
                            .when(show_exec, |d| {
                                let menu = div()
                                    .id(("auto-em-menu", select_gen as usize))
                                    .w_full()
                                    .p(zpx(4.))
                                    .rounded(r_md())
                                    .bg(c(t.floating))
                                    .border_1()
                                    .border_color(c(t.border))
                                    .floating_surface(t)
                                    .shadow_xl()
                                    .flex()
                                    .flex_col()
                                    .gap(zpx(2.))
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    .children([AutomationExecutionMode::Workspace, AutomationExecutionMode::Worktree].into_iter().map(|m| {
                                        let active = execution_mode == m;
                                        div()
                                            .id(ElementId::Name(
                                                format!("auto-em-opt-{:?}", m).into(),
                                            ))
                                            .px(zpx(8.))
                                            .py(zpx(7.))
                                            .rounded(r_sm())
                                            .cursor_pointer()
                                            .when(active, |d| d.bg(c(t.selected)))
                                            .when(!active, |d| d.hover_fade(c(t.hover), None))
                                            .active(|s| s.opacity(0.75))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap(zpx(8.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(zpx(1.))
                                                    .child(
                                                        div()
                                                            .text_size(zpx(12.5))
                                                            .font_weight(gpui::FontWeight::MEDIUM)
                                                            .text_color(c(t.text))
                                                            .child(m.label()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(zpx(11.))
                                                            .text_color(c(t.text_faint))
                                                            .child(m.description()),
                                                    ),
                                            )
                                            .when(active, |d| {
                                                d.child(
                                                    div()
                                                        .flex_none()
                                                        .text_color(c(t.accent))
                                                        .child(Icon::Check.el(zpx(13.))),
                                                )
                                            })
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, _, cx| {
                                                    if let Some(d) = this.automations.draft.as_mut()
                                                    {
                                                        d.execution_mode = m;
                                                    }
                                                    this.close_automation_select(cx);
                                                },
                                            ))
                                    }));
                                d.child(
                                    gpui::deferred(
                                        div()
                                            .absolute()
                                            .top(zpx(60.))
                                            .left_0()
                                            .right_0()
                                            .child(dropdown_motion(
                                                menu,
                                                ("auto-em-pop", exec_gen as usize),
                                                is_exec_closing && !is_exec_open,
                                                reduced,
                                            )),
                                    )
                                    .with_priority(2),
                                )
                            })
                            .child(
                                div()
                                    .text_size(zpx(11.5))
                                    .text_color(c(t.text_faint))
                                    .child(format!(
                                        "{} Full access: it never stops to ask for approval.",
                                        execution_mode.description()
                                    )),
                            )
                            .child(
                                div()
                                    .pt(zpx(4.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(zpx(12.))
                                            .text_color(c(t.text_muted))
                                            .child("Keep rolling MEMORY.md across runs"),
                                    )
                                    .child(toggle("auto-draft-mem".to_string(), memory, t).on_click(
                                        cx.listener(|this, _: &ClickEvent, _, cx| {
                                            if let Some(d) = this.automations.draft.as_mut() {
                                                d.memory = !d.memory;
                                            }
                                            cx.notify();
                                        }),
                                    )),
                            )
                    })
                    .when_some(error, |d, msg| {
                        d.child(
                            div()
                                .text_size(zpx(12.))
                                .text_color(c(t.danger))
                                .child(msg),
                        )
                    })
                    .child(
                        div()
                            .pt(zpx(12.))
                            .border_t_1()
                            .border_color(c(t.border).opacity(0.5))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(zpx(11.5))
                                    .text_color(c(t.text_faint))
                                    .child("Esc to cancel"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(8.))
                                    .child(
                                        button(
                                            "auto-modal-cancel",
                                            "Cancel",
                                            ButtonKind::Secondary,
                                            true,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.automations.draft = None;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        button(
                                            "auto-modal-save",
                                            if saving { "Saving…" } else { "Save Automation" },
                                            ButtonKind::Primary,
                                            !saving,
                                            t,
                                        )
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                if !saving {
                                                    this.save_automation_draft(cx);
                                                }
                                            },
                                        )),
                                    ),
                            ),
                    );

        let card_motion = crate::motion::appear(
            card,
            ("auto-modal-card-in", modal_gen as usize),
            crate::motion::BASE,
            12.,
            reduced,
        );
        let scrim = div()
            .id(("auto-modal-backdrop", modal_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p(zpx(24.))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.automations.draft = None;
                cx.notify();
            }))
            .child(card_motion);

        Some(
            crate::motion::fade_in(scrim, ("auto-modal-scrim-in", modal_gen as usize), reduced)
                .into_any_element(),
        )
    }

    pub(super) fn render_automation_memory_modal_overlay(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reduced = self.reduced();
        let mem_gen = self.automations.memory_gen;
        let m = self.automations.memory_draft.as_ref()?;
        let title = format!("{} · MEMORY.md", m.automation_name);
        let path = m.path.clone();
        let input = m.input.clone();
        let loading = m.loading;
        let saving = m.saving;
        let error = m.error.clone();
        input.update(cx, |s, _| s.set_editor_style(super::editor_style(t)));
        let focused = gpui::Focusable::focus_handle(input.read(cx), cx).is_focused(window);

        let card = div()
            .id(("auto-mem-card", mem_gen as usize))
            .w(zpx(560.))
            .max_w(gpui::relative(0.92))
            .rounded(r_lg())
            .bg(c(t.floating))
            .border_1()
            .border_color(c(t.border))
            .floating_surface(t)
            .shadow_2xl()
            .p(zpx(22.))
            .flex()
            .flex_col()
            .gap(zpx(12.))
            .cursor_default()
            .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(8.))
                                    .child(
                                        div()
                                            .text_color(c(t.accent))
                                            .child(Icon::Brain.el(zpx(16.))),
                                    )
                                    .child(
                                        div()
                                            .text_size(zpx(15.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(c(t.text))
                                            .child(title),
                                    ),
                            )
                            .child(icon_button("auto-mem-close", Icon::Close, t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.automations.memory_draft = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .text_size(zpx(12.))
                            .text_color(c(t.text_muted))
                            .child("Injected into each run so recurring automations remember past findings and avoid duplicate work."),
                    )
                    .when(!path.is_empty(), |d| {
                        d.child(
                            div()
                                .truncate()
                                .font_family(MONO)
                                .text_size(zpx(11.))
                                .text_color(c(t.text_faint))
                                .child(path),
                        )
                    })
                    .child(
                        div()
                            .min_h(zpx(56.))
                            .px(zpx(10.))
                            .py(zpx(8.))
                            .rounded(r_md())
                            .border_1()
                            .border_color(c(if focused { t.accent } else { t.border }))
                            .bg(c(t.window))
                            .flex()
                            .items_center()
                            .child(if loading {
                                div()
                                    .text_size(zpx(12.5))
                                    .text_color(c(t.text_faint))
                                    .child("Loading memory…")
                                    .into_any_element()
                            } else {
                                div().w_full().child(input).into_any_element()
                            }),
                    )
                    .when_some(error, |d, msg| {
                        d.child(
                            div()
                                .text_size(zpx(12.))
                                .text_color(c(t.danger))
                                .child(msg),
                        )
                    })
                    .child(
                        div()
                            .pt(zpx(4.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                button(
                                    "auto-mem-clear",
                                    "Clear Memory",
                                    ButtonKind::Secondary,
                                    !saving && !loading,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if !saving && !loading {
                                        this.save_memory_draft(true, cx);
                                    }
                                })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(8.))
                                    .child(
                                        button(
                                            "auto-mem-cancel",
                                            "Cancel",
                                            ButtonKind::Secondary,
                                            true,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.automations.memory_draft = None;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        button(
                                            "auto-mem-save",
                                            if saving { "Saving…" } else { "Save Memory" },
                                            ButtonKind::Primary,
                                            !saving && !loading,
                                            t,
                                        )
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                if !saving && !loading {
                                                    this.save_memory_draft(false, cx);
                                                }
                                            },
                                        )),
                                    ),
                            ),
                    );

        let card_motion = crate::motion::appear(
            card,
            ("auto-mem-card-in", mem_gen as usize),
            crate::motion::BASE,
            12.,
            reduced,
        );
        let scrim = div()
            .id(("auto-mem-backdrop", mem_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p(zpx(24.))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.automations.memory_draft = None;
                cx.notify();
            }))
            .child(card_motion);

        Some(
            crate::motion::fade_in(scrim, ("auto-mem-scrim-in", mem_gen as usize), reduced)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_automations_run_and_show_as_direct_workspace() {
        assert_eq!(
            scope_mode(AutomationExecutionMode::ReadOnly),
            AutomationExecutionMode::Workspace
        );
        assert_eq!(
            scope_mode(AutomationExecutionMode::Worktree),
            AutomationExecutionMode::Worktree
        );
        assert_eq!(
            scope_mode(AutomationExecutionMode::Workspace),
            AutomationExecutionMode::Workspace
        );
    }

    #[test]
    fn plain_line_strips_markdown_markers() {
        assert_eq!(
            markdown_plain_line("## Summary\n\n**Done**: see `skills` page\n- first item"),
            "Summary"
        );
        assert_eq!(
            markdown_plain_line("- **Skills** page has [three](https://x) tabs"),
            "Skills page has three tabs"
        );
        assert_eq!(markdown_plain_line("   "), "");
    }

    #[test]
    fn output_prefers_detail_messages_then_preview() {
        assert_eq!(run_output_text(&[], "hello\n---\ntail"), "hello");
        assert_eq!(
            run_output_text(&["a".into(), "b".into()], "preview"),
            "a\n\nb"
        );
    }

    #[test]
    fn saved_permission_is_full_access() {
        assert_eq!(
            keel_proto::PermissionMode::parse(AUTOMATION_PERMISSION),
            keel_proto::PermissionMode::FullAccess
        );
    }
}

/// Debug builds only: `dev_control` hooks for the Schedules row and Runs
/// detail, each calling the method its click would call.
impl KeelWindow {
    pub(in crate::view) fn dev_automation(&mut self, cmd: &str, arg: &str, cx: &mut Context<Self>) -> String {
        let find = |this: &Self, id: &str| {
            this.automations
                .entries
                .iter()
                .find(|e| e.config.id == id)
                .map(|e| e.config.clone())
        };
        match cmd {
            "auto_list" => {
                let cfgs: Vec<&AutomationConfig> =
                    self.automations.entries.iter().map(|e| &e.config).collect();
                let runs: Vec<serde_json::Value> = self
                    .state
                    .automation_runs(true)
                    .into_iter()
                    .map(|r| serde_json::json!({ "id": r.id, "title": r.title }))
                    .collect();
                return serde_json::json!({ "configs": cfgs, "runs": runs, "selected": self.automations.selected_run_chat_id, "row_menu": self.automations.row_menu, "tab": format!("{:?}", self.automations.tab) }).to_string();
            }
            "auto_upsert" => {
                let Ok(cfg) = serde_json::from_str::<AutomationConfig>(arg) else {
                    return "error: bad config json".into();
                };
                let Some(client) = self.client.clone() else {
                    return "error: no client".into();
                };
                let payload = serde_json::to_value(&cfg).unwrap_or_default();
                cx.spawn(async move |this, cx| {
                    let _ = client.call("automations_upsert", payload).await;
                    let _ = this.update(cx, |this, cx| this.load_automations(cx));
                })
                .detach();
            }
            "auto_delete" => self.delete_automation_by_id(arg.to_string(), cx),
            "auto_toggle" => {
                let Some(cfg) = find(self, arg) else { return "error: no automation".into() };
                self.toggle_automation_enabled(cfg, cx);
            }
            "auto_run" => self.run_automation_now(arg.to_string(), cx),
            "auto_banner" => {
                self.automations.daemon_dismissed = arg == "off";
                cx.notify();
            }
            "auto_menu" => {
                if arg.is_empty() || self.automations.row_menu.as_deref() == Some(arg) {
                    self.automations.row_menu = None;
                } else {
                    self.automations.row_menu_owner = Some(arg.to_string());
                    self.automations.row_menu = Some(arg.to_string());
                }
                cx.notify();
            }
            "auto_select" => {
                self.automations.selected_run_chat_id = Some(arg.to_string());
                self.automations.run_menu = false;
                cx.notify();
            }
            "auto_detail_scroll" => {
                let y: f32 = arg.parse().unwrap_or(0.);
                self.automations
                    .detail_scroll
                    .set_offset(gpui::point(gpui::px(0.), gpui::px(y)));
                cx.notify();
            }
            "auto_continue" => {
                let Some(id) = self.automations.selected_run_chat_id.clone() else {
                    return "error: no run selected".into();
                };
                self.set_automation_run_review_state(id, AutomationReviewState::Promoted, true, cx);
            }
            _ => return format!("error: unknown {cmd}"),
        }
        "ok".into()
    }
}
