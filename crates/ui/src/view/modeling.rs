//! The local 3D canvas is a locked-down CEF page. The renderer and each GLB
//! travel over the same local DevTools channel used by presentation previews.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui::{AppContext, Context, Window};
use serde_json::{Value, json};

use super::KeelWindow;
use crate::browser::NativePage;
use crate::view::right_panel::RightTabKind;

const SHELL: &str = include_str!("../modeling/shell.html");
const RENDERER: &str = include_str!("../modeling/viewer.min.js");
const CHUNK: usize = 768 * 1024;
const MAX_STATE: u64 = 8 * 1024 * 1024;

/// A finished model card is permission to view this chat's saved canvas, not
/// to run a modeling tool. The pose may be from an earlier saved revision.
fn saved_teammate_model_poster(data_dir: &Path, chat: &str, poster: &Path) -> Result<PathBuf, &'static str> {
    const NO_BOARD: &str = "This teammate’s saved 3D scene is no longer available.";
    const NOT_OWNED: &str = "This image isn’t a saved 3D preview from this conversation.";
    let board_path = keel_proto::modeling::board_dir(data_dir, chat).ok_or(NO_BOARD)?;
    let canonical_parent = board_path.parent().ok_or(NO_BOARD)?
        .canonicalize().map_err(|_| NO_BOARD)?;
    let board = board_path.canonicalize().map_err(|_| NO_BOARD)?;
    // A board path cannot redirect to another chat's board even when the
    // redirected poster would also resolve inside it.
    if board != canonical_parent.join(board_path.file_name().ok_or(NO_BOARD)?) {
        return Err(NO_BOARD);
    }
    if !poster.is_absolute() {
        return Err(NOT_OWNED);
    }
    let image = poster.canonicalize().map_err(|_| NOT_OWNED)?;
    let host_render = image.file_name().and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("render-"))
        .and_then(|name| name.strip_suffix(".png"))
        .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    let folder = image.parent().ok_or(NOT_OWNED)?;
    let revision = folder.parent() == Some(board.as_path()) && keel_proto::modeling::is_saved_revision(folder);
    if !host_render || (folder != board && !revision) || !image.is_file() {
        return Err(NOT_OWNED);
    }
    let state = std::fs::symlink_metadata(folder.join(keel_proto::modeling::STATE_FILE))
        .map_err(|_| NO_BOARD)?;
    if !state.is_file() || state.len() == 0 || state.len() > MAX_STATE {
        return Err(NO_BOARD);
    }
    Ok(image)
}

/// Match the browser pane's short settle window between agent tool calls.
fn modeling_tool_active(tool: &crate::markdown::ToolEntry, running: bool, now_ms: i64) -> bool {
    let name = tool.name.strip_prefix("mcp__").unwrap_or(&tool.name);
    let Some((server, name)) = name.rsplit_once("__") else {
        return false;
    };
    if !matches!(server, "keel-modeling" | "keel_modeling")
        || !keel_proto::modeling::TOOLS.contains(&name)
    {
        return false;
    }
    if matches!(tool.state.as_str(), "running" | "in_progress") {
        return running;
    }
    if !matches!(tool.state.as_str(), "done" | "error" | "cancelled") {
        return false;
    }
    let grace_ms = super::agent::AGENT_SETTLE_GRACE.as_millis() as i64;
    tool.ended_ms
        .is_some_and(|end| now_ms >= end && now_ms.saturating_sub(end) < grace_ms)
}

fn modeling_turn_active<'a>(
    entries: impl Iterator<Item = &'a crate::view::MsgEntry>,
    subagents: &std::collections::BTreeMap<String, Value>,
    running: bool,
    now_ms: i64,
) -> bool {
    entries
        .take_while(|entry| entry.role != "user")
        .filter(|entry| entry.role == "assistant")
        .flat_map(|entry| &entry.steps)
        .any(|step| match step {
            crate::turn::Step::Tools(tools) => tools
                .iter()
                .any(|tool| modeling_tool_active(tool, running, now_ms)),
            crate::turn::Step::Subagent { subagent_id, .. } => {
                subagents.get(subagent_id).is_some_and(|record| {
                    crate::turn::doc_steps(record)
                        .iter()
                        .any(|step| match step {
                            crate::turn::DocStep::Tools(tools) => tools
                                .iter()
                                .any(|tool| modeling_tool_active(tool, running, now_ms)),
                            _ => false,
                        })
                })
            }
            _ => false,
        })
}

async fn evaluate(page: &NativePage, expression: &str) -> Result<Value, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    page.send_cdp(
        "Runtime.evaluate",
        json!({
            "expression": expression, "awaitPromise": true, "returnByValue": true
        }),
        move |result| {
            let _ = tx.send(result);
        },
    );
    let mut result = rx
        .await
        .map_err(|_| "The 3D canvas stopped responding.")??;
    if result.get("exceptionDetails").is_some() {
        return Err("The 3D canvas could not display this model.".into());
    }
    Ok(result["result"]["value"].take())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn snapshot(
    board: &Path,
    previous: Option<Stamp>,
) -> Result<Option<(Stamp, u64, Option<Vec<u8>>)>, String> {
    snapshot_with_scope(board, previous, false)
}

fn snapshot_with_scope(
    board: &Path,
    previous: Option<Stamp>,
    owned: bool,
) -> Result<Option<(Stamp, u64, Option<Vec<u8>>)>, String> {
    let path = board.join(keel_proto::modeling::STATE_FILE);
    if owned {
        let canonical = board.canonicalize().map_err(|_| "The saved 3D board is unavailable.")?;
        let parent = board.parent().and_then(|path| path.canonicalize().ok())
            .ok_or("The saved 3D board is unavailable.")?;
        if canonical != parent.join(board.file_name().ok_or("Invalid 3D board.")?)
            || !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file())
        {
            return Err("The saved 3D board is unavailable.".into());
        }
    }
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Could not read the 3D scene: {error}")),
    };
    let stamp = Stamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    };
    if Some(stamp) == previous {
        return Ok(None);
    }
    if metadata.len() > MAX_STATE {
        return Err("The 3D scene history is too large.".into());
    }
    let mut state = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_STATE + 1).read_to_end(&mut state))
        .map_err(|e| format!("Could not read the 3D scene: {e}"))?;
    if state.len() as u64 > MAX_STATE {
        return Err("The 3D scene history is too large.".into());
    }
    let state: Value =
        serde_json::from_slice(&state).map_err(|_| "The saved 3D scene is invalid.")?;
    let revision = state["revision"]
        .as_u64()
        .ok_or("The saved 3D scene has no revision.")?;
    let bytes = match state.get("preview") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) if *name == keel_proto::modeling::preview_name(revision) => {
            let preview = board.join(name);
            if owned && !std::fs::symlink_metadata(&preview).is_ok_and(|meta| meta.is_file()) {
                return Err("The saved 3D preview does not belong to this board.".into());
            }
            let file = std::fs::File::open(preview)
                .map_err(|e| format!("Could not read the 3D preview: {e}"))?;
            let mut bytes = Vec::new();
            file.take(keel_proto::modeling::MAX_PREVIEW_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("Could not read the 3D preview: {e}"))?;
            if bytes.len() as u64 > keel_proto::modeling::MAX_PREVIEW_BYTES {
                return Err("The 3D preview is too large.".into());
            }
            Some(bytes)
        }
        _ => return Err("The saved 3D preview reference is invalid.".into()),
    };
    Ok(Some((stamp, revision, bytes)))
}

async fn show_snapshot(
    page: &NativePage,
    revision: u64,
    bytes: Option<Vec<u8>>,
) -> Result<(), String> {
    let Some(bytes) = bytes else {
        evaluate(page, &format!("window.keelModel.clear({revision})")).await?;
        return Ok(());
    };
    evaluate(
        page,
        &format!("window.keelModel.begin({}, {revision})", bytes.len()),
    )
    .await?;
    for chunk in bytes.chunks(CHUNK) {
        evaluate(
            page,
            &format!("window.keelModel.append('{}')", STANDARD.encode(chunk)),
        )
        .await?;
    }
    evaluate(page, "window.keelModel.commit()").await?;
    Ok(())
}

/// Render only a saved chat snapshot. The agent never supplies a URL, path
/// or script. An isolated page leaves the user's camera and playback alone.
pub(super) async fn render_preview(
    data: PathBuf,
    chat: String,
    params: Value,
    cx: &gpui::AsyncApp,
) -> Result<Value, String> {
    let board = keel_proto::modeling::board_dir(&data, &chat).ok_or("Invalid 3D chat.")?;
    let (_, revision, bytes) = cx
        .background_spawn(async move { snapshot(&board, None) })
        .await?
        .ok_or("No 3D scene.")?;
    if params["revision"].as_u64() != Some(revision) || bytes.is_none() {
        return Err("No matching 3D revision.".into());
    }
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let page = NativePage::offscreen(tx, &data)?;
    page.load_html(&SHELL.replace("__KEEL_THEME__", "light"));
    let render = async {
        loop {
            cx.background_executor().timer(Duration::from_millis(40)).await;
            if evaluate(&page, "location.protocol === 'data:' && !!document.getElementById('canvas')").await.ok() == Some(Value::Bool(true)) {
                break;
            }
        }
        page.lock_navigation();
        evaluate(&page, RENDERER).await?;
        evaluate(&page, "window.keelModel.setActivity(false, true, '#1d68bd')").await?;
        show_snapshot(&page, revision, bytes).await?;
        let image = evaluate(&page, &format!("window.keelModel.capture({params})")).await?;
        Ok(json!({"url":null,"title":"3D preview","open":false,"image_base64":image}))
    };
    let pump = async {
        loop {
            page.spin_soon();
            cx.background_executor().timer(Duration::from_millis(16)).await;
        }
    };
    tokio::select! {
        result = render => result,
        _ = pump => unreachable!(),
        _ = cx.background_executor().timer(Duration::from_secs(20)) => Err("3D preview timed out.".into()),
    }
}

impl KeelWindow {
    /// The current chat's latest turn can contain direct MCP calls and
    /// subagent calls. Old turns must not light up a new, unrelated turn.
    pub(in crate::view) fn modeling_agent_active(&self, chat: &str) -> bool {
        if self.current_chat.as_deref() != Some(chat) {
            return false;
        }
        let running = self.active_status() == Some(keel_proto::ChatStatus::Running);
        let now_ms = crate::state::AppState::now_ms();
        modeling_turn_active(
            self.msg_order
                .iter()
                .rev()
                .filter_map(|id| self.messages.get(id)),
            &self.subagents,
            running,
            now_ms,
        )
    }

    pub(in crate::view) fn open_inline_model(
        &mut self,
        poster: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let poster = if self.active_bot().is_some() {
            let checked = self.teammate_artifact_owner()
                .ok_or("Open the teammate’s conversation to view its 3D scene.")
                .and_then(|owner| saved_teammate_model_poster(&self.state.data_dir, owner, &poster));
            let poster = match checked {
                Ok(poster) => poster,
                Err(reason) => {
                    self.report("Could not open the 3D canvas", reason);
                    cx.notify();
                    return;
                }
            };
            let mounted = if self.teammate_artifact_owner().is_some() {
                self.open_right_panel(window, cx);
                let revision = poster.parent().filter(|dir| keel_proto::modeling::is_saved_revision(dir))
                    .map(Path::to_path_buf);
                self.open_model_board(revision, window, cx);
                self.right_panel_open() && match self.right_panel_active_kind() {
                    Some(RightTabKind::Browser(id)) => self.browser.tab_ix(*id).is_some_and(|ix| {
                        self.browser.tabs[ix].modeling_chat == self.current_chat
                    }),
                    _ => false,
                }
            } else {
                false
            };
            if !mounted {
                self.report("Could not open the 3D canvas", "The conversation’s artifact panel is unavailable.");
                cx.notify();
                return;
            }
            poster
        } else {
            self.right_launch(
                crate::view::right_panel::LauncherAction::Modeling,
                window,
                cx,
            );
            poster
        };
        let saved = poster.parent().filter(|dir| self.active_bot().is_some() && keel_proto::modeling::is_saved_revision(dir));
        if let Some(tab) = self.browser.tabs.iter_mut().find(|tab| {
            tab.native.is_none() && tab.modeling_chat.is_some()
                && tab.modeling_revision.as_deref() == saved
                && tab.modeling_chat == self.current_chat
        }) {
            tab.modeling_poster = Some(poster);
        }
    }

    pub(in crate::view) fn open_modeling_canvas(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_model_board(None, window, cx);
    }

    fn open_model_board(&mut self, revision: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.current_chat.clone() else {
            return;
        };
        let Some(board) = keel_proto::modeling::board_dir(&self.state.data_dir, &chat) else {
            return;
        };
        let saved_teammate = self.teammate_artifact_owner().is_some();
        let board = revision.clone().unwrap_or(board);
        let existing = self
            .browser
            .tabs
            .iter()
            .position(|tab| tab.modeling_chat.as_deref() == Some(chat.as_str())
                && tab.modeling_revision == revision);
        let ix = match existing {
            Some(ix) => ix,
            None => {
                let id = if saved_teammate {
                    let ix = self.browser.push_tab();
                    self.browser.tabs[ix].id
                } else {
                    self.acquire_user_browser_tab()
                };
                let Some(ix) = self.browser.tab_ix(id) else {
                    return;
                };
                self.browser.tabs[ix].modeling_chat = Some(chat.clone());
                self.browser.tabs[ix].modeling_revision = revision;
                ix
            }
        };
        let id = self.browser.tabs[ix].id;
        let replace_launcher = !saved_teammate;
        self.right_ensure_kind(RightTabKind::Browser(id), true, replace_launcher, Some(window), cx);
        if existing.is_some() && self.browser.tabs[ix].native.is_some() {
            return;
        }
        let painted = Self::after_panel_paint(window);
        self.browser.tabs[ix]._modeling = Some(cx.spawn_in(window, async move |this, cx| {
            // Browser creation is synchronous on macOS. Keep it out of the slide,
            // including on slower displays, without adding a delay to reduced motion.
            let mut frame = painted;
            loop {
                if frame.await.is_err() { return; }
                let next = this.update_in(cx, |this, window, _| {
                    this.right_panel_toggling().then(|| Self::after_panel_paint(window))
                });
                match next {
                    Ok(Some(next)) => frame = next,
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
            let started = this.update_in(cx, |this, window, cx| {
                // Tabs can move or disappear while the drawer paints.
                let ix = this.browser.tab_ix(id)?;
                let tab = &this.browser.tabs[ix];
                if tab.modeling_chat.as_deref() != Some(chat.as_str()) || tab.native.is_some() {
                    return None;
                }
                cx.notify();
                if !this.ensure_native_page(ix, window, cx) { return None; }
                let page = this.browser.tabs[ix].native.clone()?;
                let dark = crate::view::controls::is_dark(this.browser_tokens(window));
                let shell = SHELL.replace("__KEEL_THEME__", if dark { "dark" } else { "light" });
                let url = NativePage::html_data_url(&shell);
                page.load(&url);
                this.browser.tabs[ix].loading(url);
                this.pump_load(ix, window, cx);
                Some((page, dark))
            });
            let Ok(Some((page, dark))) = started else { return };
            let mut ready = false;
            for _ in 0..200 {
                cx.background_executor().timer(Duration::from_millis(40)).await;
                if evaluate(&page, "location.protocol === 'data:' && !!document.getElementById('canvas')").await.ok() == Some(Value::Bool(true)) {
                    ready = true;
                    break;
                }
            }
            if ready {
                page.lock_navigation();
                ready = evaluate(&page, RENDERER).await.is_ok();
            }
            if !ready {
                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(ix) = this.browser.tab_ix(id) {
                        this.browser.tabs[ix].error = Some("Couldn’t start the 3D canvas.".into());
                        cx.notify();
                    }
                });
                return;
            }
            let _ = evaluate(&page, &format!("window.keelModel.setTheme({dark})")).await;
            let mut applied: Option<Stamp> = None;
            let mut last_dark = dark;
            let mut last_error = false;
            let mut last_activity = None;
            let mut shown_activity = None;
            let mut shown_floating_dock = None;
            let mut loading = true;
            let mut first_poll = true;
            loop {
                // Probe immediately on startup. Throttle even when the tab is hidden.
                if !first_poll {
                    cx.background_executor().timer(Duration::from_millis(300)).await;
                }
                first_poll = false;
                let current = this.update_in(cx, |this, window, _| {
                    let ix = this.browser.tab_ix(id)?;
                    let active = this.current_chat.as_deref() == Some(chat.as_str()) && this.is_browser_tab_showing(ix);
                    let tokens = this.browser_tokens(window);
                    let dark = crate::view::controls::is_dark(tokens);
                    let working = this.modeling_agent_active(&chat);
                    let floating_dock = active && this.floating_chat_full_view();
                    Some((active, dark, working, this.reduced(), tokens.info, floating_dock))
                });
                let Ok(Some((active, current_dark, working, reduced, info, floating_dock))) = current else { break };
                if last_activity != Some(working) {
                    last_activity = Some(working);
                    let _ = this.update_in(cx, |_, _, cx| cx.notify());
                }
                if !active { continue; }
                if shown_floating_dock != Some(floating_dock)
                    && evaluate(&page, &format!(
                        "document.documentElement.toggleAttribute('data-floating-composer', {floating_dock})"
                    )).await.is_ok()
                {
                    shown_floating_dock = Some(floating_dock);
                }
                if current_dark != last_dark {
                    if evaluate(&page, &format!("window.keelModel.setTheme({current_dark})")).await.is_ok() {
                        last_dark = current_dark;
                    }
                }
                let activity = (working, reduced, info);
                if shown_activity != Some(activity)
                    && evaluate(&page, &format!("window.keelModel.setActivity({working}, {reduced}, '#{:06x}')", info >> 8)).await.is_ok()
                {
                    shown_activity = Some(activity);
                }
                let path: PathBuf = board.clone();
                let loaded = cx.background_spawn(async move {
                    snapshot_with_scope(&path, applied, saved_teammate)
                }).await;
                let mut unavailable = None;
                match loaded {
                    Ok(Some((_, _, None))) | Ok(None) if loading && saved_teammate => {
                        unavailable = Some("The saved 3D scene has no interactive preview.");
                    }
                    Ok(Some((stamp, revision, bytes))) => {
                        last_error = false;
                        if show_snapshot(&page, revision, bytes).await.is_ok() {
                            applied = Some(stamp);
                        } else if loading && saved_teammate {
                            unavailable = Some("The 3D canvas couldn’t load this saved scene.");
                        }
                    }
                    Ok(None) => { last_error = false; }
                    Err(error) if !last_error => {
                        tracing::warn!(target: "keel_ui::modeling", %error, "3D preview refresh failed");
                        last_error = true;
                        if loading && saved_teammate {
                            unavailable = Some("The interactive preview for this 3D scene is unavailable.");
                        }
                    }
                    Err(_) => {}
                }
                if let Some(reason) = unavailable {
                    let _ = this.update_in(cx, |this, _, cx| {
                        if let Some(ix) = this.browser.tab_ix(id) {
                            let tab = &mut this.browser.tabs[ix];
                            tab.page.loading = false;
                            tab.error = Some(reason.into());
                            cx.notify();
                        }
                    });
                    break;
                }
                if loading {
                    let _ = evaluate(&page, "document.documentElement.removeAttribute('data-loading')").await;
                    let _ = this.update_in(cx, |this, _, cx| {
                        if let Some(ix) = this.browser.tab_ix(id) {
                            this.browser.tabs[ix].modeling_poster = None;
                            cx.notify();
                        }
                    });
                    loading = false;
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_teammate_model_requires_its_own_board_and_render() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("keel-saved-model-{}", uuid::Uuid::new_v4()));
        let chat = "c49e8ca7-d171-4d99-80b1-07d89f85d427";
        let other_chat = "c49e8ca7-d171-4d99-80b1-07d89f85d428";
        let board = keel_proto::modeling::board_dir(&root, chat).unwrap();
        let other = keel_proto::modeling::board_dir(&root, other_chat).unwrap();
        fs::create_dir_all(&board).unwrap();
        fs::create_dir_all(&other).unwrap();
        let render = format!("render-{}.png", "a".repeat(64));
        let delivered = board.join(&render);
        let foreign = other.join(&render);
        fs::write(&delivered, "poster").unwrap();
        fs::write(&foreign, "foreign poster").unwrap();
        assert!(saved_teammate_model_poster(&root, chat, &delivered).is_err());
        fs::write(board.join("scene.json"), r#"{"revision":5,"preview":"preview-5.glb"}"#).unwrap();
        assert_eq!(saved_teammate_model_poster(&root, chat, &delivered).unwrap(), delivered.canonicalize().unwrap());
        assert!(saved_teammate_model_poster(&root, chat, &foreign).is_err());
        let arbitrary = board.join("not-a-model.png");
        fs::write(&arbitrary, "not a host poster").unwrap();
        assert!(saved_teammate_model_poster(&root, chat, &arbitrary).is_err());
        assert!(saved_teammate_model_poster(&root, chat, Path::new(&render)).is_err());
        #[cfg(unix)]
        {
            let link = board.join(format!("render-{}.png", "b".repeat(64)));
            std::os::unix::fs::symlink(foreign, &link).unwrap();
            assert!(saved_teammate_model_poster(&root, chat, &link).is_err());
            let foreign_preview = other.join("preview-5.glb");
            fs::write(&foreign_preview, "foreign model").unwrap();
            std::os::unix::fs::symlink(foreign_preview, board.join("preview-5.glb")).unwrap();
            assert!(snapshot_with_scope(&board, None, true).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn agent_indicator_tracks_only_current_modeling_tools_and_settles() {
        let tool = |name: &str, state: &str, ended_ms| crate::markdown::ToolEntry {
            name: name.into(),
            state: state.into(),
            ended_ms,
            ..Default::default()
        };
        let active = tool("keel-modeling__model_eval", "running", None);
        assert!(modeling_tool_active(&active, true, 10_000));
        assert!(!modeling_tool_active(&active, false, 10_000));
        let done = tool("mcp__keel_modeling__model_preview", "done", Some(10_000));
        assert!(modeling_tool_active(&done, false, 12_999));
        assert!(!modeling_tool_active(&done, false, 13_000));
        assert!(!modeling_tool_active(&done, true, 9_999));
        assert!(!modeling_tool_active(
            &tool("other__model_eval", "running", None),
            true,
            10_000
        ));
        assert!(!modeling_tool_active(
            &tool("keel-modeling__other", "running", None),
            true,
            10_000
        ));
        assert!(!modeling_tool_active(
            &tool("keel-modeling__model_eval", "pending", None),
            true,
            10_000
        ));
    }

    #[test]
    fn agent_indicator_ignores_old_turns_and_includes_subagents() {
        let entry = |role: &str, steps| crate::view::MsgEntry {
            role: role.into(),
            bot_id: None,
            blocks: crate::markdown::MessageBlockState::new("test".into()),
            steps,
            images: Vec::new(),
            design_refs: Vec::new(),
        };
        let tool = crate::markdown::ToolEntry {
            name: "keel-modeling__model_eval".into(),
            state: "running".into(),
            ..Default::default()
        };
        let old = entry("assistant", vec![crate::turn::Step::Tools(vec![tool])]);
        let user = entry("user", Vec::new());
        let unrelated = entry("assistant", Vec::new());
        let mut subagents = std::collections::BTreeMap::new();
        assert!(!modeling_turn_active(
            [&unrelated, &user, &old].into_iter(),
            &subagents,
            true,
            10_000
        ));
        subagents.insert(
            "sub".into(),
            json!({"parts":[{"kind":"tool","name":"keel-modeling__model_eval","state":"running"}]}),
        );
        let current = entry(
            "assistant",
            vec![crate::turn::Step::Subagent {
                subagent_id: "sub".into(),
                name: "agent".into(),
                state: "running".into(),
                summary: String::new(),
            }],
        );
        assert!(modeling_turn_active(
            [&current, &user, &old].into_iter(),
            &subagents,
            true,
            10_000
        ));
        assert!(!modeling_turn_active(
            [&current, &user, &old].into_iter(),
            &subagents,
            false,
            10_000
        ));
    }

    #[test]
    fn snapshot_reads_only_the_current_revision_inside_its_board() {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let board =
            std::env::temp_dir().join(format!("keel-model-view-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&board).unwrap();
        std::fs::write(board.join("preview-3.glb"), b"glTF").unwrap();
        let state = board.join(keel_proto::modeling::STATE_FILE);
        std::fs::write(&state, r#"{"revision":3,"preview":"preview-3.glb"}"#).unwrap();
        let (_, revision, bytes) = snapshot(&board, None).unwrap().unwrap();
        assert_eq!(revision, 3);
        assert_eq!(bytes.as_deref(), Some(b"glTF".as_slice()));
        std::fs::write(&state, r#"{"revision":4,"preview":"../outside.glb"}"#).unwrap();
        assert!(snapshot(&board, None).is_err());
        std::fs::remove_dir_all(board).unwrap();
    }
}
