//! Debug builds only: the commands `crate::dev_control` receives, each run
//! through the method its click or key would call. Never activates the
//! window: checking a change must not take the user's screen.

use gpui::{Context, Window};
use serde_json::json;

use super::KeelWindow;
use super::composer_view::Picker;

thread_local! {
    pub(super) static ROW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static LIST_RENDERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SIDEBAR_RENDERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SIDEBAR_FALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static LIST_ANIMATING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn wheel_frame_args(
    arg: &str,
    width: f32,
    height: f32,
) -> Result<(f32, Option<(f32, f32)>), &'static str> {
    let mut words = arg.split_ascii_whitespace();
    let finite = |word: Option<&str>| {
        word.and_then(|w| w.parse::<f32>().ok())
            .filter(|v| v.is_finite())
    };
    let delta = finite(words.next()).ok_or("expected finite pixels")?;
    let Some(x) = words.next() else {
        return Ok((delta, None));
    };
    let x = finite(Some(x)).ok_or("expected finite x and y")?;
    let y = finite(words.next()).ok_or("expected finite x and y")?;
    if words.next().is_some() {
        return Err("expected wheel_frame <px> [x y]");
    }
    if !(0. ..width).contains(&x) || !(0. ..height).contains(&y) {
        return Err("wheel position is outside the viewport");
    }
    Ok((delta, Some((x, y))))
}

#[cfg(test)]
mod wheel_frame_tests {
    use super::wheel_frame_args;

    #[test]
    fn debug_wheel_supports_center_or_valid_window_points() {
        let parse = |s| wheel_frame_args(s, 1200., 800.);
        assert_eq!(parse("-64"), Ok((-64., None)));
        assert_eq!(parse("64 818.5 5"), Ok((64., Some((818.5, 5.)))));
        for invalid in [
            "NaN", "1 inf 4", "1 2 NaN", "1 2", "1 2 3 4", "1 -1 0", "1 1200 1", "1 0 800",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }
}

/// `wheel_frame <px> [x y]` times one GPUI wheel event and CPU draw.
/// Coordinates are logical window points; omit them for the transcript center.
/// Excludes presentation and vsync. Never synthesizes system input.
pub(super) fn wheel_frame(
    list: &gpui::ListState,
    arg: &str,
    started: Option<std::time::Instant>,
    window: &mut Window,
    cx: &mut gpui::App,
) -> String {
    let viewport = window.viewport_size();
    let (dy, at) = match wheel_frame_args(arg, viewport.width.into(), viewport.height.into()) {
        Ok(args) => args,
        Err(error) => return format!("error: {error}"),
    };
    let position = at
        .map(|(x, y)| gpui::point(gpui::px(x), gpui::px(y)))
        .unwrap_or_else(|| list.viewport_bounds().center());
    ROW_BUILDS.set(0);
    LIST_RENDERS.set(0);
    SIDEBAR_RENDERS.set(0);
    SIDEBAR_FALLBACKS.set(0);
    LIST_ANIMATING.set(false);
    let start = started.unwrap_or_else(std::time::Instant::now);
    window.dispatch_event(
        gpui::PlatformInput::Scroll(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(dy))),
            touch_phase: gpui::TouchPhase::Moved,
            ..Default::default()
        }),
        cx,
    );
    window.draw(cx).clear(cx);
    let us = start.elapsed().as_micros();
    let top = list.logical_scroll_top();
    let mp = window.mouse_position();
    json!({"us": us, "row": top.item_ix, "offset": f32::from(top.offset_in_item),
        "built": ROW_BUILDS.get(), "renders": LIST_RENDERS.get(),
        "sidebar_renders": SIDEBAR_RENDERS.get(),
        "sidebar_fallbacks": SIDEBAR_FALLBACKS.get(),
        "list_anim": LIST_ANIMATING.get(),
        "mouse": [f32::from(mp.x), f32::from(mp.y)],
        "height": f32::from(list.viewport_bounds().size.height)})
    .to_string()
}

/// `trace on`: one row per frame of the layout the chat column gets (the
/// values render chose, and the bounds the last paint measured), so a
/// slide can be checked for rewraps and pops by numbers, not by eye.
#[derive(Default)]
pub(super) struct GeoTrace {
    pub on: std::cell::Cell<bool>,
    pub start: std::cell::Cell<Option<std::time::Instant>>,
    pub frames: std::cell::RefCell<Vec<serde_json::Value>>,
    /// Painted (x, width) of the transcript's list and the composer's box.
    pub list: std::cell::Cell<(f32, f32, f32)>,
    pub dock: std::cell::Cell<(f32, f32, f32)>,
    /// Painted (x, width) of the outline (points) pill, the docked composer's
    /// panel and its send button.
    pub panel: std::cell::Cell<(f32, f32, f32)>,
    pub send: std::cell::Cell<(f32, f32, f32)>,
    /// Painted box of the outline (points) pill, and the last code block and
    /// tool row the transcript painted.
    pub points: std::cell::Cell<(f32, f32, f32)>,
    pub code: std::cell::Cell<(f32, f32, f32)>,
    pub tool: std::cell::Cell<(f32, f32, f32)>,
}

impl GeoTrace {
    /// A zero-size canvas recording its parent's painted (x, width) into `cell`.
    pub fn probe(
        this: &std::rc::Rc<Self>,
        which: fn(&Self) -> &std::cell::Cell<(f32, f32, f32)>,
    ) -> Option<gpui::AnyElement> {
        use gpui::{IntoElement, Styled};
        if !this.on.get() {
            return None;
        }
        let me = this.clone();
        Some(
            gpui::canvas(
                move |b, _, _| {
                    which(&me).set((
                        f32::from(b.origin.x),
                        f32::from(b.size.width),
                        f32::from(b.size.height),
                    ))
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }

    pub fn push(&self, row: serde_json::Value) {
        if !self.on.get() {
            return;
        }
        let ms = self
            .start
            .get()
            .map_or(0., |at| at.elapsed().as_secs_f32() * 1e3);
        let (lx, lw, lh) = self.list.get();
        let (dx, dw, dh) = self.dock.get();
        let (pnx, pnw, pnh) = self.panel.get();
        let (sx, sw, _) = self.send.get();
        let (ox, ow, _) = self.points.get();
        let (cdx, cdw, cdh) = self.code.get();
        let (tx, tw, th) = self.tool.get();
        let mut frames = self.frames.borrow_mut();
        if frames.len() < 2000 {
            frames.push(json!({
                "ms": (ms * 10.).round() / 10.,
                "now": row,
                "painted": {
                    "list_x": lx, "list_w": lw, "dock_x": dx, "dock_w": dw,
                    "list_h": lh, "dock_h": dh,
                    "panel_x": pnx, "panel_w": pnw, "panel_h": pnh,
                    "send_x": sx, "send_w": sw,
                    "points_x": ox, "points_w": ow,
                    "code_x": cdx, "code_w": cdw, "code_h": cdh,
                    "tool_x": tx, "tool_w": tw, "tool_h": th,
                },
            }));
        }
    }
}

impl KeelWindow {
    // Append to a separate synthetic reply without jumping back to the tail.
    // Exercise the same publication and remeasurement as an incoming delta.
    pub(super) fn dev_stream_delta(&mut self) {
        const ID: &str = "stream-fixture-delta";
        let Some(last) = self.transcript.items.last() else {
            return;
        };
        if last.message_id != "stream-fixture" && last.message_id != ID {
            return;
        }
        let mut content = match &last.block {
            crate::markdown::TranscriptBlock::Paragraph { content, .. }
                if last.message_id == ID =>
            {
                content.clone()
            }
            _ => String::new(),
        };
        content.push_str(" next");
        let animate = self.transcript.animate_new;
        self.transcript.animate_new = true;
        self.transcript.publish_message(
            ID,
            "assistant",
            vec![crate::markdown::TranscriptBlock::Paragraph {
                id: format!("{ID}#0"),
                content,
                spans: Vec::new(),
            }],
            &[],
            true,
            crate::transcript::RowTransition::Automatic,
        );
        self.transcript.animate_new = animate;
    }

    pub(super) fn dev_command(
        &mut self,
        line: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let (cmd, arg) = line
            .split_once(' ')
            .map_or((line, ""), |(c, a)| (c, a.trim()));
        let mut files_out = None;
        let answer = match cmd {
            "state" => return self.dev_state(cx),
            #[cfg(debug_assertions)]
            "audit_paste" => return self.audit_paste(arg,cx),
            #[cfg(debug_assertions)]
            "motion" => return self.dev_motion(arg, cx),
            #[cfg(debug_assertions)]
            "dismiss_lease" => return self.dev_dismiss_lease(arg, window, cx),
            #[cfg(debug_assertions)]
            "automation_status" => return self.dev_automation_status(window, cx).to_string(),
            #[cfg(debug_assertions)]
            "acp_models" => return self.dev_acp_models(arg, window, cx),
            #[cfg(debug_assertions)]
            "picker_motion" => return self.model_picker_motion_report(),
            #[cfg(debug_assertions)]
            "audit_error_notice" => {
                if self.status_message.is_some() {
                    return "busy: a notice is already active".into();
                }
                self.stage_notice("QA notice: overlay layering check".into());
                cx.notify();
                return "ok".into();
            }
            #[cfg(debug_assertions)]
            "audit_inline_error" => {
                let reason = match arg {
                    "rate_limit" => "rate_limit: The usage limit has been reached (http 429)",
                    "unknown" => "Unexpected provider response from QA fixture",
                    _ => return "usage: audit_inline_error rate_limit|unknown".into(),
                };
                let id = format!("error-qa-{}", uuid::Uuid::new_v4());
                let entry = self.message_entry(&id, "error");
                entry.blocks.set_text(&format!("⚠ {reason}"));
                self.publish_rows(&id);
                "ok"
            }
            c if c.starts_with("files_") => {
                // Through the redraw below, so a screenshot shows the change.
                files_out = self.files_dev(c, arg, window, cx);
                if files_out.is_some() {
                    ""
                } else {
                    "unknown files command"
                }
            }
            "chats" => {
                let mut chats: Vec<_> = self
                    .state
                    .chats
                    .values()
                    .filter(|c| !c.archived && !c.tombstoned)
                    .collect();
                chats.sort_by_key(|c| std::cmp::Reverse(c.last_message_at));
                let rows: Vec<_> = chats
                    .iter()
                    .map(|c| json!({"id": c.id, "title": c.title, "space": c.space_id, "harness": c.harness, "model": c.model, "status": format!("{:?}", c.status)}))
                    .collect();
                return json!(rows).to_string();
            }
            "open" => {
                if !self.state.chats.contains_key(arg) {
                    return format!("error: no chat {arg:?}");
                }
                self.close_pages();
                self.finish_settings_exit(cx);
                self.state.open_or_focus_tab(arg);
                "ok"
            }
            "new" => {
                self.close_pages();
                self.create_new_session(None, None, cx);
                "ok"
            }
            "type" => {
                let text = arg.replace("\\n", "\n");
                self.composer.update(cx, |s, cx| {
                    s.set_value(&text, window, cx);
                    let end = s.value().len();
                    s.set_selected_range(end..end, cx);
                });
                self.update_mention(cx);
                "ok"
            }
            "send" => {
                self.handle_primary_button(window, cx);
                "ok"
            }
            "folder" => {
                self.close_pages();
                self.use_folder_for_new_chat(arg.to_string(), cx);
                "ok"
            }
            "subagents" => {
                let rows: Vec<serde_json::Value> = self
                    .subagents
                    .iter()
                    .map(|(id, sub)| {
                        serde_json::json!({
                            "id": id,
                            "status": sub.get("status"),
                            "description": sub.get("description"),
                            "active_tool": sub.get("active_tool"),
                        })
                    })
                    .collect();
                return serde_json::Value::Array(rows).to_string();
            }
            // The same method the row's stop button calls.
            "stop_subagent" => {
                self.stop_subagent(arg, cx);
                "ok"
            }
            "model" => {
                let known = self
                    .models
                    .get(&self.selected_harness)
                    .is_some_and(|l| l.models.iter().any(|m| m.id == arg));
                if !known {
                    return format!(
                        "error: {arg:?} is not a {} model (open `picker model` to load the list)",
                        self.selected_harness
                    );
                }
                self.select_model(arg.to_string(), None, cx);
                self.set_picker(None, cx);
                "ok"
            }
            "picker" => {
                let picker = match arg {
                    "model" => Some(Picker::Model),
                    "branch" => Some(Picker::Branch),
                    "folder" => Some(Picker::Folder),
                    "repo" => Some(Picker::Repo),
                    "none" | "" => None,
                    other => return format!("error: no picker {other:?}"),
                };
                self.set_picker(picker, cx);
                "ok"
            }
            "settings" => {
                if arg.is_empty() {
                    self.toggle_settings(cx);
                } else if let Some(tab) = super::settings::SettingsTab::from_name(arg) {
                    if !self.settings_surface.is_open() {
                        self.open_settings(cx);
                    }
                    self.select_settings_tab(tab, cx);
                } else {
                    return format!("error: unknown settings tab {arg:?}");
                }
                "ok"
            }
            "scroll_settings" => {
                let y: f32 = arg.parse().unwrap_or(-320.);
                self.settings_detail_scroll
                    .set_offset(gpui::point(gpui::px(0.), gpui::px(y)));
                "ok"
            }
            "sound_menu" => {
                self.show_sound_menu = !self.show_sound_menu;
                "ok"
            }
            "preview_sound" => {
                self.preview_sound(cx);
                "ok"
            }
            "theme" => {
                match arg {
                    "dark" => self.state.set_theme(Some(keel_proto::ThemeChoice::Dark)),
                    "light" => self.state.set_theme(Some(keel_proto::ThemeChoice::Light)),
                    _ => self.state.set_theme(None),
                }
                cx.notify();
                "ok"
            }
            "open_diagram" => {
                let row_id = arg.to_string();
                if let Some(item) = self.transcript.items.iter().find(|i| i.row_id() == row_id) {
                    if let crate::markdown::TranscriptBlock::Code { content, .. } = &item.block {
                        let col = f32::from(crate::style::TRANSCRIPT_MAX_WIDTH);
                        let swapped =
                            crate::mermaid::maybe_swap_direction(content, col).into_owned();
                        let view = std::rc::Rc::new(std::cell::RefCell::new(
                            crate::mermaid_viewer::Viewport::default(),
                        ));
                        self.open_lightbox(
                            super::Lightbox::Diagram {
                                row_id: row_id.clone(),
                                source: swapped,
                                view,
                            },
                            cx,
                        );
                        "ok"
                    } else {
                        "error: not a code block"
                    }
                } else {
                    "error: diagram row not found"
                }
            }
            "close_lightbox" => {
                self.close_lightbox(cx);
                "ok"
            }
            "open_shots" => {
                if let Some((ix, paths)) =
                    self.transcript.items.iter().find_map(|i| match &i.block {
                        crate::markdown::TranscriptBlock::Shots { paths, .. }
                            if !paths.is_empty() =>
                        {
                            Some((0usize, paths.clone()))
                        }
                        _ => None,
                    })
                {
                    let resolved = paths.iter().map(|p| self.resolve_image_path(p)).collect();
                    self.open_image_gallery(resolved, ix, cx);
                    "ok"
                } else {
                    "error: no shots row in transcript"
                }
            }
            "diagram_menu" => {
                let row_id = if arg.is_empty() {
                    self.transcript
                        .items
                        .iter()
                        .find_map(|i| {
                            if matches!(
                                &i.block,
                                crate::markdown::TranscriptBlock::Chart { .. }
                                    | crate::markdown::TranscriptBlock::Code { .. }
                            ) {
                                Some(i.row_id().to_string())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default()
                } else {
                    arg.to_string()
                };
                if self.diagram_menu.as_deref() == Some(&row_id) {
                    self.diagram_menu = None;
                } else {
                    self.diagram_menu = Some(row_id);
                }
                cx.notify();
                "ok"
            }
            "chart_kind" => {
                let mut parts = arg.split_whitespace();
                let first = parts.next().unwrap_or("");
                let (row_id, kind_str) = if first == "line" || first == "bar" {
                    ("", first)
                } else {
                    (first, parts.next().unwrap_or("bar"))
                };
                let kind = match kind_str {
                    "line" => crate::chart::Kind::Line,
                    _ => crate::chart::Kind::Bar,
                };
                let items = std::rc::Rc::make_mut(&mut self.transcript.items);
                if let Some((idx, item)) = items.iter_mut().enumerate().find(|(_, i)| {
                    matches!(&i.block, crate::markdown::TranscriptBlock::Chart { .. })
                        && (row_id.is_empty() || i.row_id() == row_id)
                }) {
                    if let crate::markdown::TranscriptBlock::Chart { chart, .. } = &mut item.block {
                        chart.kind = kind;
                    }
                    self.transcript.bump_items();
                    self.transcript.list_state.remeasure_items(idx..idx + 1);
                }
                cx.notify();
                "ok"
            }
            "chart_hover" => {
                let mut parts = arg.split_whitespace();
                let first = parts.next().unwrap_or("");
                let (row_id, group_str) = if first == "none"
                    || first == "rest"
                    || first == "reset"
                    || first.chars().all(|c| c.is_ascii_digit())
                {
                    ("", Some(first))
                } else {
                    (first, parts.next())
                };
                let group = match group_str {
                    Some("reset") | None => None,
                    Some("none") | Some("rest") => Some(None),
                    Some(s) => s.parse::<usize>().ok().map(Some),
                };
                let target_row = if row_id.is_empty() {
                    self.transcript
                        .items
                        .iter()
                        .find_map(|i| {
                            if matches!(&i.block, crate::markdown::TranscriptBlock::Chart { .. }) {
                                Some(i.row_id().to_string())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default()
                } else {
                    row_id.to_string()
                };
                crate::transcript::dev_set_chart_hover(&target_row, group);
                if let Some(idx) = self
                    .transcript
                    .items
                    .iter()
                    .position(|i| i.row_id() == target_row)
                {
                    self.transcript.list_state.remeasure_items(idx..idx + 1);
                }
                cx.notify();
                "ok"
            }
            "chart_toggle_series" => {
                let mut parts = arg.split_whitespace();
                let first = parts.next().unwrap_or("0");
                let (row_id, ix) = if first.chars().all(|c| c.is_ascii_digit()) {
                    ("", first)
                } else {
                    (first, parts.next().unwrap_or("0"))
                };
                let target_row = if row_id.is_empty() {
                    self.transcript
                        .items
                        .iter()
                        .find_map(|i| {
                            if matches!(&i.block, crate::markdown::TranscriptBlock::Chart { .. }) {
                                Some(i.row_id().to_string())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default()
                } else {
                    row_id.to_string()
                };
                let base = format!("{target_row}~hide-series-{ix}");
                let is_hidden = self.expanded_tools.contains(&format!("{base}=1"));
                let next = if is_hidden {
                    format!("{base}=0")
                } else {
                    format!("{base}=1")
                };
                self.toggle_row(&next, cx);
                if let Some(idx) = self
                    .transcript
                    .items
                    .iter()
                    .position(|i| i.row_id() == target_row)
                {
                    self.transcript.list_state.remeasure_items(idx..idx + 1);
                }
                "ok"
            }
            "skills" => {
                if self.main_page() != crate::view::main_route::MainPage::Skills
                    || self.settings_surface.is_open()
                {
                    self.open_skills(cx);
                }
                if !arg.is_empty() {
                    self.dev_toggle_skill_pack(arg, cx);
                }
                "ok"
            }
            "bots" => {
                if arg.is_empty() {
                    self.open_bots_page(cx);
                } else {
                    self.open_bot(arg, cx);
                }
                "ok"
            }
            "automations" => {
                if self.main_page() != crate::view::main_route::MainPage::Automations {
                    self.open_automations_page(cx);
                }
                match arg {
                    "queue" => {
                        self.automations.draft = None;
                        self.automations.tab = super::automations::AutomationsTab::ReviewQueue;
                        cx.notify();
                    }
                    "schedules" => {
                        self.automations.draft = None;
                        self.automations.tab = super::automations::AutomationsTab::Schedules;
                        cx.notify();
                    }
                    "new" => {
                        self.open_new_automation_modal(None, window, cx);
                    }
                    _ => {}
                }
                "ok"
            }
            #[cfg(debug_assertions)]
            "mcp_form_status" => return self.dev_mcp_form_status(window, cx).to_string(),
            "mcp_page" => return self.dev_mcp_page(arg, window, cx),
            // The Enter key on the open `@` menu: take its highlighted item.
            "mention_accept" => {
                self.accept_mention(None, false, window, cx);
                "ok"
            }
            // Type at the caret, keeping inline pills (unlike `type`).
            "append" => {
                // The socket trims each line, so `~` stands for a space.
                let text = arg.replace("\\n", "\n").replace('~', " ");
                self.composer
                    .update(cx, |s, cx| s.insert(text.clone(), window, cx));
                self.update_mention(cx);
                "ok"
            }
            "auto_list" | "auto_upsert" | "auto_delete" | "auto_toggle" | "auto_run"
            | "auto_banner" | "auto_menu" | "auto_select" | "auto_detail_scroll"
            | "auto_continue" => {
                return self.dev_automation(cmd, arg, cx);
            }
            "bot_info" => {
                if self.bots.store.by_id(arg).is_none() {
                    return format!("error: no bot {arg:?}");
                }
                if self.current_dm_header_bot().is_some_and(|b| b.id == arg) {
                    self.open_dm_history(true, window, cx);
                } else {
                    self.open_bot_info(arg, cx);
                }
                "ok"
            }
            "sidebar_section" if matches!(arg, "tools" | "projects" | "spaces" | "chats") => {
                self.toggle_section_fold(arg, cx);
                "ok"
            }
            "sidebar_mode" => {
                match arg {
                    "chats" => self.switch_sidebar(false, true, cx),
                    "team" => self.switch_sidebar(true, true, cx),
                    "add" => self.show_teammate_starters(cx),
                    _ => return "error: expected chats, team or add".into(),
                }
                "ok"
            }
            "sidebar" => {
                self.toggle_sidebar(cx);
                "ok"
            }
            "right_panel" => {
                match arg {
                    "" => self.toggle_right_panel(window, cx),
                    "launcher" => self.right_new_tab(window, cx),
                    "subagents" => self.open_subagents_panel(window, cx),
                    "design_frames" => self.right_launch(
                        super::right_panel::LauncherAction::DesignFrames,
                        window,
                        cx,
                    ),
                    "modeling" => self.right_launch(
                        super::right_panel::LauncherAction::Modeling,
                        window,
                        cx,
                    ),
                    "changes" => {
                        self.right_launch(super::right_panel::LauncherAction::Changes, window, cx)
                    }
                    "file" | "files" => {
                        self.right_launch(super::right_panel::LauncherAction::File, window, cx)
                    }
                    "browser" => {
                        self.right_launch(super::right_panel::LauncherAction::Browser, window, cx)
                    }
                    "terminal" => {
                        self.right_launch(super::right_panel::LauncherAction::Terminal, window, cx)
                    }
                    _ => return "err: unknown right_panel arg".into(),
                }
                "ok"
            }
            "right_new_tab" => {
                self.right_new_tab(window, cx);
                "ok"
            }
            "right_close_tab" => {
                self.right_close_active_tab(window, cx);
                "ok"
            }
            "browser" => {
                self.toggle_browser(window, cx);
                "ok"
            }
            "expand" | "browser_expand" => {
                self.toggle_right_panel_expand(cx);
                "ok"
            }
            "nav" | "browser_nav" => {
                self.right_open_or_focus_browser(window, cx);
                let url = crate::browser::normalize_address(arg).unwrap_or_else(|| arg.to_string());
                self.browser_load(url, window, cx);
                "ok"
            }
            "nav_hidden" => {
                let url = crate::browser::normalize_address(arg).unwrap_or_else(|| arg.to_string());
                self.browser_load(url, window, cx);
                "ok"
            }
            "wait_settle" => {
                let ms: u64 = arg.parse().unwrap_or(2000);
                let start = std::time::Instant::now();
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    while start.elapsed() < std::time::Duration::from_millis(ms) {
                        native.spin();
                        #[cfg(target_os = "macos")]
                        crate::dev_control::redraw();
                        std::thread::sleep(std::time::Duration::from_millis(16));
                    }
                }
                "ok"
            }
            "shot" | "browser_shot" => {
                let path = if arg.is_empty() {
                    "/tmp/keel-cef-shot.png"
                } else {
                    arg
                };
                let path = std::path::PathBuf::from(path);
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    match native.read_frame_png() {
                        Ok(bytes) => {
                            if std::fs::write(&path, bytes).is_ok() {
                                cx.notify();
                                #[cfg(target_os = "macos")]
                                crate::dev_control::redraw();
                                return format!("saved: {}", path.display());
                            }
                        }
                        Err(e) => return format!("error: {e}"),
                    }
                }
                "error: no active browser tab".into()
            }
            "mcp_snapshot" => {
                let mode = if arg == "text" { "text" } else { "interactive" };
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    match native
                        .eval_agent_sync(&format!("snapshot({{ mode: {:?} }})", mode), 10000)
                    {
                        Ok(snap) => return snap,
                        Err(e) => return format!("error: {e}"),
                    }
                }
                "error: no active browser tab".into()
            }
            "mcp_click" => {
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    let code = if arg.starts_with('{') {
                        format!("act('click', {})", arg)
                    } else {
                        format!("act('click', {{ ref: {:?} }})", arg)
                    };
                    match native.eval_agent_sync(&code, 10000) {
                        Ok(res) => {
                            cx.notify();
                            #[cfg(target_os = "macos")]
                            crate::dev_control::redraw();
                            return res;
                        }
                        Err(e) => return format!("error: {e}"),
                    }
                }
                "error: no active browser tab".into()
            }
            "mcp_type" => {
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    let mut parts = arg.splitn(2, ' ');
                    let target_ref = parts.next().unwrap_or("");
                    let text = parts.next().unwrap_or("");
                    let code =
                        format!("act('type', {{ ref: {:?}, text: {:?} }})", target_ref, text);
                    match native.eval_agent_sync(&code, 10000) {
                        Ok(res) => {
                            cx.notify();
                            #[cfg(target_os = "macos")]
                            crate::dev_control::redraw();
                            return res;
                        }
                        Err(e) => return format!("error: {e}"),
                    }
                }
                "error: no active browser tab".into()
            }
            "mcp_scroll" => {
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    let dy: f64 = arg.parse().unwrap_or(300.0);
                    let code = format!("act('scroll', {{ dy: {} }})", dy);
                    match native.eval_agent_sync(&code, 10000) {
                        Ok(res) => {
                            cx.notify();
                            #[cfg(target_os = "macos")]
                            crate::dev_control::redraw();
                            return res;
                        }
                        Err(e) => return format!("error: {e}"),
                    }
                }
                "error: no active browser tab".into()
            }
            "mcp_screenshot" => {
                let mut parts = arg.split_whitespace();
                let path = parts.next().unwrap_or("/tmp/keel-mcp-shot.png");
                let full = parts
                    .next()
                    .map(|p| p == "full" || p == "true")
                    .unwrap_or(false);
                let path = std::path::PathBuf::from(path);
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    match native.screenshot_sync(full, 15000) {
                        Ok(bytes) => {
                            if std::fs::write(&path, &bytes).is_ok() {
                                return format!(
                                    "saved: {} ({} bytes)",
                                    path.display(),
                                    bytes.len()
                                );
                            } else {
                                return format!("error: failed to write to {}", path.display());
                            }
                        }
                        Err(e) => return format!("error: {e}"),
                    }
                }
                "error: no active browser tab".into()
            }
            "cdp" => {
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    let mut parts = arg.splitn(2, ' ');
                    let method = parts.next().unwrap_or("");
                    let params: serde_json::Value = parts
                        .next()
                        .and_then(|p| serde_json::from_str(p).ok())
                        .unwrap_or(serde_json::json!({}));
                    match native.send_cdp_sync(method, params, 10000) {
                        Ok(res) => return res.to_string(),
                        Err(e) => return format!("error: {e}"),
                    }
                }
                "error: no active browser tab".into()
            }
            "mcp_eval" => {
                let active = self.browser.active;
                let _ = self.ensure_native_page(active, window, cx);
                if let Some(native) = self.browser.active_native_page() {
                    match native.send_cdp_sync(
                        "Runtime.evaluate",
                        serde_json::json!({
                            "expression": arg,
                            "returnByValue": true,
                            "awaitPromise": true
                        }),
                        10000,
                    ) {
                        Ok(res) => return res.to_string(),
                        Err(e) => return format!("error: {e}"),
                    }
                }
                "error: no active browser tab".into()
            }

            "browser_clipboard_set" => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(arg.to_string()));
                "ok"
            }
            "browser_clipboard_get" => {
                return cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
            }
            // Dispatch through the real GPUI hitbox/capture path without
            // moving the system pointer or touching another application.
            "right_resize_input" => {
                let mut words = arg.split_whitespace();
                let action = words.next().unwrap_or_default();
                let Some(x) = words
                    .next()
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|x| x.is_finite())
                else {
                    return "error: expected action and x coordinate".into();
                };
                let y = f32::from(window.viewport_size().height) / 2.;
                let position = gpui::point(gpui::px(x), gpui::px(y));
                let button = gpui::MouseButton::Left;
                let event = match action {
                    "press" | "double" => gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                        button,
                        position,
                        click_count: if action == "double" { 2 } else { 1 },
                        first_mouse: false,
                        modifiers: Default::default(),
                    }),
                    "drag" | "move" => gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position,
                        pressed_button: (action == "drag").then_some(button),
                        modifiers: Default::default(),
                    }),
                    "release" => gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                        button,
                        position,
                        click_count: 1,
                        modifiers: Default::default(),
                    }),
                    _ => return "error: unknown right_resize_input action".into(),
                };
                window.defer(cx, move |window, cx| {
                    window.dispatch_event(event, cx);
                });
                return "ok".into();
            }
            #[cfg(debug_assertions)]
            "right_resize_state" => {
                let width = self.right_panel_width(window);
                return json!({
                    "width": width,
                    "handle_x": f32::from(window.viewport_size().width) - width + 2.,
                    "state": self.right_panel_resize_state(),
                    "native_resizing": self.browser.active_native_page().is_some_and(|page| page.is_drag_resizing()),
                    "open": self.right_panel_open(),
                    "expanded": self.right_panel_expanded(),
                }).to_string();
            }
            "browser_state" => {
                let b = &self.browser;
                let tab = b.tab();
                let native_info = b
                    .active_native_page()
                    .map(|n| n.debug_info())
                    .unwrap_or(serde_json::Value::Null);
                return json!({
                    "open": self.is_browser_tab_showing(b.active),
                    "expanded": self.right_panel.expanded,
                    "expanding": self.right_panel_expanding(),
                    "expand_from": self.right_panel.expand_from,
                    "expand_fraction": self.right_panel_expanded_fraction(),
                    "active": b.active,
                    "tabs_count": b.tabs.len(),
                    "tab_id": tab.id,
                    "tab_page_url": tab.page.url,
                    "tab_page_title": tab.page.title,
                    "tab_loading": tab.page.loading,
                    "tab_progress": tab.page.progress,
                    "tab_parked": tab.parked,
                    "has_native": tab.native.is_some(),
                    "native": native_info,
                })
                .to_string();
            }
            "files" => {
                self.toggle_files(window, cx);
                "ok"
            }
            "show_file" => {
                self.show_file(arg.to_string(), window, cx);
                "ok"
            }
            "terminal" => {
                self.toggle_terminal(window, cx);
                "ok"
            }
            "suggest" => {
                if arg.is_empty() {
                    self.prompt_suggestion = None;
                } else {
                    self.prompt_suggestion = Some(arg.to_string());
                    self.prompt_suggestion_at = Some(std::time::Instant::now());
                }
                cx.notify();
                "ok"
            }
            "points" => {
                let pts = self.transcript.user_points().len();
                return format!("timeline:{pts}");
            }
            "effort" => {
                self.open_picker_with_search(Picker::Model, window, cx);
                "ok"
            }
            "permission" => {
                self.show_permission_menu = !self.show_permission_menu;
                cx.notify();
                "ok"
            }
            "layout" => {
                let col = self.column_max();
                let open = self.sidebar_open_now();
                let right_open = self.right_panel_open_now();
                let collapsed = self.state.ui_settings.sidebar_collapsed;
                return json!({
                    "sidebar_collapsed": collapsed,
                    "sidebar_open_now": open,
                    "right_panel_open": self.right_panel_open(),
                    "right_panel_open_now": right_open,
                    "right_panel_tab": self.right_panel_active_kind().map(|k| match k {
                        super::right_panel::RightTabKind::Launcher => "launcher",
                        super::right_panel::RightTabKind::DesignFrames => "design_frames",
                        super::right_panel::RightTabKind::Changes => "changes",
                        super::right_panel::RightTabKind::File => "file",
                        super::right_panel::RightTabKind::Subagents => "subagents",
                        super::right_panel::RightTabKind::Sidechat(_) => "sidechat",
                        super::right_panel::RightTabKind::Plan(_) => "plan",
                        super::right_panel::RightTabKind::Browser(_) => "browser",
                        super::right_panel::RightTabKind::Terminal(_) => "terminal",
                    }),
                    "right_panel_tabs": self.right_panel.tabs.len(),
                    "browser_open": self.right_panel_open()
                        && matches!(self.right_panel_active_kind(), Some(super::right_panel::RightTabKind::Browser(_))),
                    "files_open": self.right_panel_open()
                        && matches!(self.right_panel_active_kind(), Some(super::right_panel::RightTabKind::Changes | super::right_panel::RightTabKind::File)),
                    "terminal_open": self.right_panel_open()
                        && matches!(self.right_panel_active_kind(), Some(super::right_panel::RightTabKind::Terminal(_))),
                    "browser_allowed": self.right_panel_allowed(),
                    "column_max": f32::from(col),
                })
                .to_string();
            }
            "scroll_row" => {
                let Some(index) = self
                    .transcript
                    .items
                    .iter()
                    .position(|item| item.row_id() == arg)
                else {
                    return "error: no such row".into();
                };
                self.transcript.scroll_to_row(index);
                "ok"
            }
            "scroll" => {
                // Like the wheel: positive moves back up the history.
                let Ok(dy) = arg.parse::<f32>() else {
                    return format!("error: scroll takes pixels, got {arg:?}");
                };
                // The list moves first: `on_wheel` reads the post-scroll position.
                self.transcript.list_state.scroll_by(gpui::px(-dy));
                if dy.abs() > 0.5 {
                    self.timeline_scroll_until.set(Some(
                        std::time::Instant::now() + std::time::Duration::from_millis(420),
                    ));
                    gpui::App::notify(&mut **cx, self.timeline_view.entity_id());
                }
                self.transcript.on_wheel(gpui::px(dy));
                "ok"
            }
            "trace" => {
                let tr = &self.geo_trace;
                match arg {
                    "on" => {
                        tr.frames.borrow_mut().clear();
                        tr.start.set(Some(std::time::Instant::now()));
                        tr.on.set(true);
                    }
                    "off" => tr.on.set(false),
                    _ => return json!(*tr.frames.borrow()).to_string(),
                }
                "ok"
            }
            c if c.starts_with("project_") => {
                let out = self.project_dev(c, arg, window, cx);
                if out != "ok" {
                    return out;
                }
                "ok"
            }
            "rows" => {
                // Row ids and kinds in the open chat, for `toggle`.
                let rows: Vec<_> = self
                    .transcript
                    .items
                    .iter()
                    .filter(|item| item.leaving.is_none())
                    .map(|item| {
                        let kind = format!("{:?}", item.block);
                        let kind = kind.split([' ', '{', '(']).next().unwrap_or("").to_string();
                        json!({"id": item.row_id(), "kind": kind})
                    })
                    .collect();
                return json!(rows).to_string();
            }
            "toggle" => {
                // Same as clicking a fold: `{head}#worked`, or `{line}=1` / `=0`.
                self.toggle_row(arg, cx);
                "ok"
            }
            "live" => {
                // `live on|off`: the open chat's last turn renders as running
                // (live line, loader, timer) without sending anything.
                // `live_step <words>` simulates the latest tool label in memory only; empty clears.
                self.dev_live = arg.trim() == "on";
                if !self.dev_live {
                    self.dev_step = None;
                }
                if let Some(last) = self.msg_order.last().cloned() {
                    self.publish_rows(&last);
                }
                self.kick_motion(cx);
                "ok"
            }
            "live_start" => {
                // Actual pre-tool loader path; no persisted history or sends.
                self.dev_live = true;
                self.dev_step = Some(String::new());
                self.loader_verbs = &["Thinking"];
                self.loader_seed.0 = std::time::Instant::now();
                self.step_line = Some(super::next_step_line(None, "Thinking", self.loader_seed.0));
                if let Some(last) = self.msg_order.last().cloned() {
                    self.publish_rows(&last);
                }
                self.kick_motion(cx);
                "ok"
            }
            "live_step" => {
                let step = arg.trim();
                self.dev_step = (!step.is_empty()).then(|| step.to_string());
                if let Some(last) = self.msg_order.last().cloned() {
                    self.publish_rows(&last);
                }
                self.kick_motion(cx);
                "ok"
            }
            "live_reply" => {
                // Reveal the saved reply while the simulated turn is still running.
                self.dev_step = None;
                if let Some(last) = self.msg_order.last().cloned() {
                    self.publish_rows(&last);
                }
                self.kick_motion(cx);
                "ok"
            }
            "live_stream" | "live_stream_file" => {
                // In-memory streaming fixture for inspecting response motion without model calls.
                // `live_stream clear` removes the fixture row; `~` stands for a space.
                // `live_stream_file <path>` reads raw markdown directly from a file.
                let id = "stream-fixture";
                if cmd == "live_stream" && arg == "clear" {
                    self.transcript.publish_message(
                        "stream-fixture-delta",
                        "assistant",
                        vec![],
                        &[],
                        false,
                        crate::transcript::RowTransition::Instant,
                    );
                    self.transcript.publish_message(
                        id,
                        "assistant",
                        vec![],
                        &[],
                        false,
                        crate::transcript::RowTransition::Instant,
                    );
                } else {
                    let text = if cmd == "live_stream_file" {
                        match std::fs::read_to_string(arg) {
                            Ok(s) => s,
                            Err(e) => return format!("err: {e}"),
                        }
                    } else {
                        arg.replace("\\n", "\n").replace('~', " ")
                    };
                    let mut state = crate::markdown::MessageBlockState::new(id.into());
                    state.set_text(&text);
                    state.reparse_tail();
                    let prev_animate = self.transcript.animate_new;
                    let prev_opened = self.transcript.opened_at;
                    self.transcript.animate_new = true;
                    self.transcript.opened_at =
                        std::time::Instant::now() - std::time::Duration::from_secs(2);
                    self.transcript.publish_message(
                        id,
                        "assistant",
                        state.all_blocks(),
                        &[],
                        true,
                        crate::transcript::RowTransition::Automatic,
                    );
                    self.transcript.animate_new = prev_animate;
                    self.transcript.opened_at = prev_opened;
                    self.transcript.set_stick(true);
                    self.transcript.scroll_to_bottom();
                }
                self.kick_motion(cx);
                "ok"
            }
            "label_motion" => {
                let now = std::time::Instant::now();
                let state = |line: &super::StepLine| {
                    let swap = line.from.as_ref();
                    let arrival = swap.map(|swap| swap.arrival_at(now));
                    json!({"label": line.shown, "width": arrival.and_then(|a| a.2).or(line.shown_w),
                        "alpha": arrival.map_or(1., |a| a.0), "lift": arrival.map_or(0., |a| a.1),
                        "animating": swap.is_some_and(|swap| swap.running(now))})
                };
                return json!({"summary": self.step_line.as_ref().map(state),
                    "tools": self.tool_lines.iter().map(|(id, line)| (id, state(line))).collect::<std::collections::HashMap<_, _>>()}).to_string();
            }
            "redraw" => "ok",
            "resume_error" => {
                let id = format!("error-{}", uuid::Uuid::new_v4());
                let entry = self.message_entry(&id, "error");
                entry.blocks.set_text("⚠ Couldn't resume this session");
                self.publish_rows(&id);
                self.mark_dirty(id, cx);
                self.composer.update(cx, |s, cx| {
                    s.set_value(
                        "Can you check the latest database migration for employees?",
                        window,
                        cx,
                    );
                });
                "ok"
            }
            "plan" => return self.dev_plan(arg, window, cx),
            "todo" => self.dev_todo(arg, cx),
            "win_shot" => {
                let path = if arg.is_empty() {
                    "/tmp/keel-win-shot.png"
                } else {
                    arg
                };
                #[cfg(target_os = "macos")]
                {
                    #[repr(C)]
                    struct CGImage {
                        _private: [u8; 0],
                    }
                    unsafe impl objc2::Encode for CGImage {
                        const ENCODING: objc2::Encoding = objc2::Encoding::Struct("CGImage", &[]);
                    }
                    unsafe impl objc2::RefEncode for CGImage {
                        const ENCODING_REF: objc2::Encoding =
                            objc2::Encoding::Pointer(&objc2::Encoding::Struct("CGImage", &[]));
                    }
                    #[link(name = "CoreGraphics", kind = "framework")]
                    unsafe extern "C" {
                        fn CGWindowListCreateImage(
                            screenBounds: objc2_foundation::NSRect,
                            listOption: u32,
                            windowID: u32,
                            imageOption: u32,
                        ) -> *const CGImage;
                        fn CGImageRelease(image: *const CGImage);
                    }
                    use objc2::MainThreadMarker;
                    use objc2::msg_send;
                    use objc2_app_kit::{NSApplication, NSBitmapImageRep};
                    use objc2_foundation::{NSData, NSDictionary, NSPoint, NSRect, NSSize};
                    if let Some(mtm) = MainThreadMarker::new() {
                        for window in NSApplication::sharedApplication(mtm).windows().iter() {
                            let wid: isize = unsafe { msg_send![&**window, windowNumber] };
                            let title = window.title().to_string();
                            if wid > 0 && (title.contains("Keel") || !title.is_empty()) {
                                let rect = NSRect {
                                    origin: NSPoint {
                                        x: f64::INFINITY,
                                        y: f64::INFINITY,
                                    },
                                    size: NSSize {
                                        width: 0.0,
                                        height: 0.0,
                                    },
                                };
                                let cg_img = unsafe {
                                    CGWindowListCreateImage(
                                        rect, 8, /* kCGWindowListOptionIncludingWindow */
                                        wid as u32, 1, /* kCGWindowImageBoundsIgnoreFraming */
                                    )
                                };
                                if !cg_img.is_null() {
                                    let rep: *mut NSBitmapImageRep = unsafe {
                                        let alloc: *mut NSBitmapImageRep =
                                            msg_send![objc2::class!(NSBitmapImageRep), alloc];
                                        msg_send![alloc, initWithCGImage: cg_img]
                                    };
                                    unsafe { CGImageRelease(cg_img) };
                                    if !rep.is_null() {
                                        let png_type: usize = 4; // NSBitmapImageFileTypePNG = 4
                                        let props = NSDictionary::<
                                            objc2_foundation::NSString,
                                            objc2::runtime::AnyObject,
                                        >::new(
                                        );
                                        let data: *mut NSData = unsafe {
                                            msg_send![rep, representationUsingType: png_type, properties: &*props]
                                        };
                                        if !data.is_null() {
                                            let bytes: *const std::ffi::c_void =
                                                unsafe { msg_send![data, bytes] };
                                            let len: usize = unsafe { msg_send![data, length] };
                                            let slice = unsafe {
                                                std::slice::from_raw_parts(bytes as *const u8, len)
                                            };
                                            if std::fs::write(path, slice).is_ok() {
                                                return format!(
                                                    "saved bitmap to {path} ({} bytes)",
                                                    len
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                "error: no macos window".into()
            }
            other => return format!("error: unknown command {other:?}"),
        };
        cx.notify();
        // gpui draws no frames while the window is hidden: draw them here
        // until the change's animations settle, so a screenshot shows it.
        // A burst of scroll commands only needs one settling loop. Dropping
        // the prior task cancels its remaining redraws.
        self.dev_redraw = Some(cx.spawn(async move |_, cx| {
            for _ in 0..45 {
                crate::dev_control::redraw();
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
            }
        }));
        files_out.unwrap_or_else(|| answer.to_string())
    }

    /// Show one plan-card state, or read and set the Plan toggle. No model turn.
    pub(super) fn dev_plan(
        &mut self,
        arg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let arg = arg.trim();
        cx.spawn(async move |_, cx| {
            for _ in 0..30 {
                crate::dev_control::redraw();
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
            }
        })
        .detach();
        if arg.is_empty() || arg == "toggle" {
            return format!("Plan {}", if self.plan_on_value() { "on" } else { "off" });
        }
        if arg == "on" || arg == "off" {
            let want = arg == "on";
            if self.plan_on_value() != want {
                self.toggle_plan_mode(cx);
            }
            return format!("Plan {}", if self.plan_on_value() { "on" } else { "off" });
        }
        if arg == "expand" {
            let row_id = "plan-fixture".to_string();
            if let Some(card) = self.plan_cards.get_mut(&row_id) {
                if card.expanded_targets.contains(&2) {
                    card.expanded_targets.remove(&2);
                } else {
                    card.expanded_targets.insert(2);
                }
                cx.notify();
                return "expanded targets toggled".into();
            }
        }
        if arg == "mode_menu" {
            let row_id = "plan-fixture".to_string();
            if let Some(card) = self.plan_cards.get_mut(&row_id) {
                card.show_mode_menu = !card.show_mode_menu;
                cx.notify();
                return "mode menu toggled".into();
            }
        }
        if arg == "drawer" || arg == "drawer_edit" || arg == "drawer_diff" {
            let row_id = "plan-fixture".to_string();
            let mode = match arg {
                "drawer_edit" => crate::plan::DrawerMode::Edit,
                "drawer_diff" => crate::plan::DrawerMode::Diff,
                _ => crate::plan::DrawerMode::Preview,
            };
            self.open_plan_drawer(row_id, mode, window, cx);
            return format!("drawer opened ({arg})");
        }
        let phase = match arg {
            "streaming" => crate::plan::Phase::Streaming,
            "ready" => crate::plan::Phase::Ready,
            "editing" => crate::plan::Phase::Editing,
            "approved" => crate::plan::Phase::Approved,
            "rejected" | "not-approved" => crate::plan::Phase::Rejected,
            other => return format!("error: no plan state {other:?}"),
        };
        let plan = crate::plan::sample_plan();
        let mut state = crate::plan::CardState::from_plan(&plan, phase);
        if phase == crate::plan::Phase::Editing {
            state.steps[0].title = "Read the composer".into();
            state.steps[1].note = "Match the chart card.".into();
        }
        if phase == crate::plan::Phase::Approved {
            state.expanded = false;
        }
        let row_id = "plan-fixture".to_string();
        if phase == crate::plan::Phase::Editing {
            self.plan_cards.insert(row_id.clone(), state.clone());
            self.fill_plan_inputs(&row_id, window, cx);
            state = self.plan_cards.get(&row_id).cloned().unwrap_or(state);
        } else {
            self.plan_cards.insert(row_id.clone(), state.clone());
        }
        let steps = self
            .plan_cards
            .get(&row_id)
            .map(|c| c.steps.clone())
            .unwrap_or(state.steps);
        let item = crate::transcript::TranscriptRowItem::new(
            "plan-fixture",
            "assistant",
            crate::markdown::TranscriptBlock::PlanCard {
                id: row_id,
                plan: plan.clone(),
            },
        );
        self.dev_plan_lock = true;
        self.transcript.set_rows(vec![item]);
        self.transcript.scroll_to_row(0);
        self.transcript.set_stick(false);
        cx.notify();
        cx.spawn(async move |_, cx| {
            for _ in 0..45 {
                crate::dev_control::redraw();
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
            }
        })
        .detach();
        crate::plan::fixture_reply(phase, &plan, &steps)
    }

    /// Inject or toggle a composer todo fixture for visual inspection.
    fn dev_todo(&mut self, arg: &str, cx: &mut Context<Self>) -> &'static str {
        let arg = arg.trim();
        let id = "todo-fixture".to_string();
        match arg {
            "clear" => {
                self.messages.remove(&id);
                self.msg_order.retain(|m| m != &id);
                self.todo_state.reset();
                cx.notify();
                return "cleared";
            }
            "toggle" => {
                self.todo_state.toggle(std::time::Instant::now());
                self.kick_motion(cx);
                cx.notify();
                return "toggled";
            }
            _ => {}
        }
        let current = if arg == "done" { None } else { Some(1) };
        let steps = crate::steps::Steps {
            items: vec![
                "Inspect transcript hover animations".into(),
                "Run cargo t and summarize results".into(),
                "Verify inline citations formatting".into(),
            ],
            current,
            kind: crate::steps::StepKind::Task,
        };
        let entry = self.message_entry(&id, "assistant");
        entry.steps = vec![crate::turn::Step::Steps {
            id: "task_steps".into(),
            steps,
        }];
        if arg == "activity" {
            // In-memory only. The Design Frames activity header must show
            // the live calls but never the completed call next to them.
            let tool = |id: &str, state: &str, label: &str| crate::markdown::ToolEntry {
                tool_id: id.into(),
                name: "read".into(),
                state: state.into(),
                label: label.into(),
                ..crate::markdown::ToolEntry::default()
            };
            entry.steps.push(crate::turn::Step::Tools(vec![
                tool("draft-layout", "running", "Inspecting frame layout"),
                tool("load-reference", "pending", "Reading design reference"),
                tool("finished-tool", "done", "Finished tool (must not show)"),
            ]));
        }
        self.kick_motion(cx);
        cx.notify();
        "ok"
    }

    /// Fixed, in-memory keymap lease for the inert Notifications sound-menu fixture.
    #[cfg(debug_assertions)]
    fn dev_dismiss_lease(&self, arg: &str, window: &Window, cx: &mut Context<Self>) -> String {
        use gpui::Focusable as _;
        const LEASE: std::time::Duration = std::time::Duration::from_secs(90);
        let saved = &self.state.ui_settings.shortcuts;
        match arg {
            "" | "status" => {}
            "on" => {
                if !self.window_active
                    || cx.windows().len() != 1
                    || self.is_recording_shortcut()
                    || !self.settings_surface.is_open()
                    || self.topmost_blocking_overlay()
                        != Some(super::overlay_routing::BlockingOverlay::Settings)
                    || self.settings_tab != super::settings::SettingsTab::Notifications
                    || !self.show_sound_menu
                {
                    return "error: requires the active Keel Notifications sound chooser".into();
                }
                let generation = match crate::keys::begin_debug_dismiss_lease(cx, saved) {
                    Ok(generation) => generation,
                    Err(why) => return format!("error: {why}"),
                };
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(LEASE).await;
                    let _ = view.update(cx, |view, cx| {
                        if crate::keys::clear_debug_dismiss_lease(
                            cx,
                            &view.state.ui_settings.shortcuts,
                            Some(generation),
                        ) {
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }
            "clear" => {
                if crate::keys::clear_debug_dismiss_lease(cx, saved, None) {
                    cx.notify();
                }
            }
            _ => return "error: expected dismiss_lease status|on|clear".into(),
        }
        let active = crate::keys::debug_dismiss_lease_active(cx);
        let (raw_f6, raw_escape, map_f6, map_escape) =
            crate::keys::debug_dismiss_key_status(cx, saved);
        json!({
            "lease_active": active,
            "lease_seconds": active.then_some(LEASE.as_secs()),
            "raw_dismiss_f6": raw_f6,
            "raw_dismiss_escape": raw_escape,
            "map_dismiss_f6": map_f6,
            "map_dismiss_escape": map_escape,
            "window_active": self.window_active,
            "settings_open": self.settings_surface.is_open(),
            "sound_menu_open": self.settings_surface.is_open() && self.show_sound_menu,
            "composer_focused": self.composer.read(cx).focus_handle(cx).is_focused(window),
        })
        .to_string()
    }

    fn dev_state(&self, cx: &Context<Self>) -> String {
        let chat = self
            .current_chat
            .as_ref()
            .and_then(|id| self.state.chats.get(id));
        let picker = self.open_picker().map(|p| match p {
            Picker::Model => "model",
            Picker::Branch => "branch",
            Picker::Folder => "folder",
            Picker::Repo => "repo",
        });
        let models: Vec<_> = self
            .models
            .get(&self.selected_harness)
            .map(|l| {
                l.models
                    .iter()
                    .map(|m| json!({"id": m.id, "name": m.name}))
                    .collect()
            })
            .unwrap_or_default();
        json!({
            "chat": self.current_chat,
            "title": chat.map(|c| c.title.clone()),
            "status": chat.map(|c| format!("{:?}", c.status)),
            "dm_activity": self.dm_progress_label(),
            "prompt_suggestion": self.prompt_suggestion,
            "harness": self.selected_harness,
            "model": self.selected_model,
            "model_label": self.model_label(),
            "effort": self.selected_effort,
            "composer": self.composer.read(cx).value().to_string(),
            "picker": picker,
            "project": self.projects.state_json(),
            "settings_open": self.settings_surface.is_open(),
            "skills_open": self.main_page() == crate::view::main_route::MainPage::Skills,
            "bots_open": self.main_page() == crate::view::main_route::MainPage::Bots,
            "skill_rows": self.skills.rows.as_ref().and_then(|r| r.as_ref().ok()).map(|r| r.len()),
            "skill_open": self.skills.expanded_skill.iter().cloned().collect::<Vec<_>>(),
            "window_active": self.window_active,
            "models": models,
        })
        .to_string()
    }
}
