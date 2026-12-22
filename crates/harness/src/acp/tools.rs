//! A session gets only private local stdio endpoints. Keel owns the MCP clients
//! so socket tokens, environment variables and HTTP headers never enter ACP.
use super::{AcpProvider, HarnessError, SessionSpec, fail};
use crate::{
    AcpCardReport, BROWSER_MCP_NAME, DESIGN_BANK_MCP_NAME, DESIGN_FRAMES_MCP_NAME, UI_MCP_NAME,
};
use keel_mcp::{McpClient, ServerConfig};
use keel_proto::{UiSettings, modeling::MCP_NAME as MODELING, settings::AgentTools};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

const TEAM: &str = "keel-team";
const SKILLS: &str = "keel-skills";

#[derive(Default, PartialEq, Eq)]
pub(super) struct Selection {
    provider: Option<AcpProvider>,
    prefs: Option<AgentTools>,
    user: Vec<crate::McpServer>,
    creator: bool,
}

impl Selection {
    pub fn read(spec: &SessionSpec, provider: AcpProvider) -> Result<Self, HarnessError> {
        let Some(dir) = spec.data_dir.as_ref() else {
            return Ok(Self::default());
        };
        // The macOS app ships with the system stdio-to-Unix-socket adapter.
        if !cfg!(target_os = "macos") {
            return Ok(Self::default());
        }
        let prefs = match UiSettings::read_from(&dir.join("ui-settings.json")) {
            Ok(mut settings) => settings
                .agent_tools
                .remove(provider.id().as_str())
                .unwrap_or_default(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => AgentTools::default(),
            Err(_) => return Err(fail("could not read tool sharing preferences")),
        };
        let user = if prefs.user_servers {
            crate::native::mcp_servers_path()
                .map(|path| crate::mcp_servers::load(&path))
                .unwrap_or_default()
                .into_iter()
                .filter(|s| {
                    s.enabled
                        && keel_proto::mcp::valid_user_mcp_server_id(&s.id)
                        && s.id != SKILLS
                        && s.id != TEAM
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok(Self {
            provider: Some(provider),
            creator: spec.bot_creator,
            prefs: Some(prefs),
            user,
        })
    }

    fn servers(&self, spec: &SessionSpec) -> BTreeMap<String, Backend> {
        let mut servers = BTreeMap::new();
        let Some(p) = self.prefs else { return servers };
        if p.builtins {
            for (name, config) in
                crate::native::builtin_servers(spec, p.ui && spec.report_acp_card.is_some())
            {
                let enabled = match name.as_str() {
                    UI_MCP_NAME => p.ui,
                    BROWSER_MCP_NAME => p.browser,
                    DESIGN_BANK_MCP_NAME => p.design_bank,
                    DESIGN_FRAMES_MCP_NAME => p.design_frames,
                    MODELING => p.modeling,
                    _ => false,
                };
                if enabled {
                    servers.insert(name, Backend::Server(config));
                }
            }
        }
        if p.skills {
            let entries = crate::builtin_skills::shared_skills(
                servers.contains_key(MODELING),
                servers.contains_key(DESIGN_FRAMES_MCP_NAME),
            );
            servers.insert(SKILLS.into(), Backend::Skills(entries));
        }
        for server in &self.user {
            servers.insert(server.id.clone(), Backend::Server(server.server_config()));
        }
        if self.creator
            && p.builtins
            && let Some(dir) = spec.data_dir.as_ref()
        {
            servers.insert(TEAM.into(), Backend::Team(dir.clone()));
        }
        servers
    }
}

enum Backend {
    Team(PathBuf),
    Server(ServerConfig),
    Skills(BTreeMap<String, &'static str>),
}

#[derive(Clone)]
struct ActiveTurn {
    report: Option<AcpCardReport>,
}

#[derive(Default)]
pub(super) struct Bridge {
    pub selection: Selection,
    pub descriptors: Vec<Value>,
    pub hint: Option<String>,
    active: Option<watch::Sender<Option<ActiveTurn>>>,
    #[cfg(unix)]
    endpoints: Vec<(PathBuf, tokio::task::JoinHandle<()>)>,
    dir: Option<PathBuf>,
}

impl Bridge {
    pub fn start(selection: Selection, spec: &SessionSpec) -> Result<Self, HarnessError> {
        let mut bridge = Self::default();
        bridge.selection = selection;
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let servers = bridge.selection.servers(spec);
            if servers.is_empty() {
                return Ok(bridge);
            }
            let dir = PathBuf::from(format!("/tmp/keel-{}", uuid::Uuid::new_v4().simple()));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .map_err(|_| fail("could not create private tool directory"))?;
            bridge.dir = Some(dir.clone());
            let (tx, rx) = watch::channel(None);
            bridge.active = Some(tx);
            let mut hint =
                String::from("Keel session: use the connected Keel tools when relevant.");
            if servers.contains_key(MODELING) {
                hint.push_str(" For 3D scenes and animations use keel-modeling in this chat, including model_preview, unless the user requests another format.");
            }
            if servers.contains_key(UI_MCP_NAME) {
                hint.push_str(" Use keel-ui for native chat cards when helpful. Do not repeat card contents in prose.");
                if servers.contains_key(MODELING) {
                    hint.push_str(" For a finished 3D scene call show_model with the PNG path from the final iso model_preview and a concise title.");
                }
            }
            if servers.contains_key(SKILLS) {
                hint.push_str(" Use keel_skill for applicable bundled guides. Read linked modeling references by passing keel-modeling/references/<filename> to keel_skill.");
            }
            if servers.contains_key(SKILLS)
                || servers
                    .keys()
                    .any(|name| keel_proto::mcp::BUILTIN_MCP_IDS.contains(&name.as_str()))
            {
                bridge.hint = Some(hint);
            }
            let image_roots =
                extra_image_roots(bridge.selection.provider, spec.data_dir.as_deref());
            for (name, backend) in servers {
                let path = dir.join(bridge.endpoints.len().to_string());
                let listener = tokio::net::UnixListener::bind(&path)
                    .map_err(|_| fail("could not bind local tool endpoint"))?;
                bridge
                    .descriptors
                    .push(json!({"name":name,"command":"/usr/bin/nc","args":["-U",path],"env":[]}));
                let cwd = spec.cwd.clone();
                let image_roots = image_roots.clone();
                let active = rx.clone();
                let task = tokio::spawn(async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        let _ = serve(stream, &name, &backend, &cwd, &image_roots, active.clone())
                            .await;
                    }
                });
                bridge.endpoints.push((path, task));
            }
        }
        Ok(bridge)
    }

    pub fn begin_turn(&self, report: Option<AcpCardReport>) {
        if let Some(tx) = &self.active {
            tx.send_replace(Some(ActiveTurn { report }));
        }
    }

    pub fn end_turn(&self) {
        if let Some(tx) = &self.active {
            tx.send_replace(None);
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        #[cfg(unix)]
        for (path, task) in self.endpoints.drain(..) {
            task.abort();
            let _ = std::fs::remove_file(path);
        }
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[cfg(unix)]
async fn serve(
    stream: tokio::net::UnixStream,
    name: &str,
    backend: &Backend,
    cwd: &std::path::Path,
    extra_image_roots: &[PathBuf],
    mut active: watch::Receiver<Option<ActiveTurn>>,
) -> std::io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut client = None;
    let mut tools = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        (&mut reader)
            .take(2 * 1024 * 1024)
            .read_until(b'\n', &mut line)
            .await?;
        if line.last() != Some(&b'\n') {
            break;
        }
        let request: Value = serde_json::from_slice(&line)?;
        let Some(id) = request.get("id") else {
            continue;
        };
        let params = &request["params"];
        let result = match request["method"].as_str() {
            Some("initialize") => Some(
                json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},
                "serverInfo":{"name":name,"version":env!("CARGO_PKG_VERSION")}}),
            ),
            Some("ping") => Some(json!({})),
            Some("tools/list") => {
                if tools.is_empty() {
                    match backend {
                        Backend::Team(dir) => {
                            tools = crate::native::team_specs(dir).into_iter().map(|(spec, _)|
                                json!({"name":spec.name,"description":spec.description,"inputSchema":spec.input_schema})
                            ).collect();
                        }
                        Backend::Skills(skills) => tools.push(json!({"name":"keel_skill",
                            "description":"Read a Keel skill or reference by name. Use keel-modeling for 3D scenes and keel-design-frames for editable designs.",
                            "inputSchema":{"type":"object","properties":{"name":{"type":"string","enum":skills.keys().collect::<Vec<_>>()}},"required":["name"]}})),
                        Backend::Server(config) => {
                            let timeout = Duration::from_millis(config.startup_timeout_ms);
                            if let Ok(c) = McpClient::start(name, config, timeout, Some(cwd)).await {
                                if let Ok(list) = c.list_tools(timeout).await {
                                    tools = list.into_iter().map(|t| json!({"name":t.name,"description":t.description,"inputSchema":t.input_schema})).collect();
                                    client = Some(c);
                                }
                            }
                            if tools.is_empty() { tracing::warn!(server=name, "No MCP tools available for external agent"); }
                        }
                    }
                }
                Some(json!({"tools":tools}))
            }
            Some("tools/call") => {
                let tool = params["name"].as_str().unwrap_or("");
                let args = &params["arguments"];
                let unavailable = || json!({"isError":true,"content":[{"type":"text","text":"Tool unavailable for this turn."}]});
                let turn = active.borrow_and_update().clone();
                let output = if turn.is_none() || !tools.iter().any(|t| t["name"] == tool) {
                    unavailable()
                } else if let Backend::Team(dir) = backend {
                    tokio::select! {
                        biased;
                        _ = active.changed() => unavailable(),
                        result = crate::native::team_call(dir, tool, args) => match result {
                            Ok(value) => json!({"content":[{"type":"text","text":value.to_string()}]}),
                            Err(reason) => json!({"isError":true,"content":[{"type":"text","text":reason}]}),
                        }
                    }
                } else if let Backend::Skills(skills) = backend {
                    match args["name"].as_str().and_then(|key| skills.get(key)) {
                        Some(text) => json!({"content":[{"type":"text","text":text}]}),
                        None => unavailable(),
                    }
                } else if let Some(c) = &client {
                    let args = if args.is_null() {
                        json!({})
                    } else {
                        args.clone()
                    };
                    if name == UI_MCP_NAME
                        && !workspace_paths_allowed(tool, &args, cwd, extra_image_roots)
                    {
                        let msg = if tool == "show_images" {
                            "Use image paths inside this chat’s workspace, temp directory, or agent artifact directory."
                        } else {
                            "Use paths inside this chat’s workspace."
                        };
                        json!({"isError":true,"content":[{"type":"text","text":msg}]})
                    } else {
                        tokio::select! {
                            biased;
                            _ = active.changed() => unavailable(),
                            result = c.call_tool(tool, args, Duration::from_secs(120)) => match result {
                                Ok(result) if name == UI_MCP_NAME && !result.is_error => {
                                    let report = turn.and_then(|t| t.report);
                                    match publish_card(&result.text, report.as_ref()) {
                                        Ok(()) => json!({"content":[{"type":"text","text":"Shown in chat. Do not repeat the card in your reply."}]}),
                                        Err(reason) => json!({"isError":true,"content":[{"type":"text","text":reason}]}),
                                    }
                                }
                                Ok(result) => {
                                    let mut content = vec![json!({"type":"text","text":result.text})];
                                    content.extend(result.images.into_iter().map(|img| json!({"type":"image","mimeType":img.mime,"data":img.data})));
                                    json!({"content":content,"isError":result.is_error})
                                }
                                Err(_) => unavailable(),
                            }
                        }
                    }
                } else {
                    unavailable()
                };
                Some(output)
            }
            _ => None,
        };
        let response = match result {
            Some(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            None => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
            }
        };
        let mut bytes = serde_json::to_vec(&response)?;
        bytes.push(b'\n');
        writer.write_all(&bytes).await?;
    }
    if let Some(c) = client {
        c.shutdown().await;
    }
    Ok(())
}

// Only the reserved, local UI backend calls this. ACP tool titles, output
// chunks and user-configured MCP results never enter this path.
fn publish_card(text: &str, report: Option<&AcpCardReport>) -> Result<(), String> {
    let spec = text
        .lines()
        .last()
        .and_then(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|spec| spec["component"].is_string() && spec["component"] != "design_frame")
        .ok_or("Invalid Keel UI card")?;
    report.ok_or("Card delivery unavailable")?(&spec)
}

fn extra_image_roots(
    provider: Option<AcpProvider>,
    data_dir: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    let mut roots = vec![std::env::temp_dir()];
    #[cfg(unix)]
    roots.push(PathBuf::from("/tmp"));
    if let Some(dir) = data_dir {
        roots.push(dir.join("screenshots"));
    }
    if provider == Some(AcpProvider::Antigravity)
        && let Some(home) = std::env::var_os("HOME")
    {
        roots.push(PathBuf::from(home).join(".gemini/antigravity-cli/brain"));
    }
    roots
}

fn is_image_file(path: &std::path::Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "avif" | "svg"
                )
            })
}

fn workspace_paths_allowed(
    tool: &str,
    args: &Value,
    cwd: &std::path::Path,
    extra_image_roots: &[PathBuf],
) -> bool {
    let cwd_canon = cwd.canonicalize().ok();
    let in_cwd = |p: &std::path::Path| {
        cwd_canon.as_deref().is_some_and(|root| p.starts_with(root)) || p.starts_with(cwd)
    };
    let in_image_roots = |p: &std::path::Path| {
        tool == "show_images"
            && is_image_file(p)
            && extra_image_roots.iter().any(|root| {
                root.canonicalize()
                    .ok()
                    .is_some_and(|canon| p.starts_with(canon))
            })
    };
    let allowed = |value: &Value| {
        let Some(path) = value.as_str() else {
            return false;
        };
        let path = path.trim().trim_matches('`');
        let path = path.strip_prefix("file://").unwrap_or(path);
        if path.contains("://") {
            return false;
        }
        let target = if let Some(rest) = path.strip_prefix("~/") {
            if tool != "show_images" {
                return false;
            }
            let Some(home) = std::env::var_os("HOME") else {
                return false;
            };
            PathBuf::from(home).join(rest)
        } else {
            cwd.join(path)
        };
        match target.canonicalize() {
            Ok(full) => in_cwd(&full) || in_image_roots(&full),
            Err(_) if tool == "show_files" => {
                // Deleted files are valid. Check the nearest surviving ancestor.
                !target
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
                    && target
                        .ancestors()
                        .find_map(|p| p.canonicalize().ok())
                        .is_some_and(|p| in_cwd(&p))
            }
            Err(_) => false,
        }
    };
    match tool {
        "show_images" | "show_files" | "show_documents" => ["paths", "images"]
            .iter()
            .filter_map(|key| args[*key].as_array())
            .flatten()
            .all(allowed),
        "show_video" => allowed(&args["path"]) && args.get("poster").is_none_or(allowed),
        "show_dashboard" => args["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|section| {
                section["component"] != "video"
                    || workspace_paths_allowed("show_video", &section["args"], cwd, &[])
            }),
        // The engine checks the canonical show_model poster against the chat's board.
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_card_requires_a_live_reporter_and_valid_final_line() {
        let report: AcpCardReport = std::sync::Arc::new(|spec| {
            assert_eq!(spec["component"], "statistics");
            Ok(())
        });
        let result = "Shown in chat.\n{\"component\":\"statistics\"}";
        publish_card(result, Some(&report)).unwrap();
        assert!(publish_card(result, None).is_err());
        assert!(publish_card("bad", Some(&report)).is_err());
        assert!(publish_card(r#"{"component":"design_frame"}"#, Some(&report)).is_err());
    }

    #[test]
    fn acp_card_media_stays_in_workspace_even_in_dashboards() {
        let cwd = std::env::current_dir().unwrap();
        assert!(workspace_paths_allowed(
            "show_files",
            &json!({"paths":["Cargo.toml"]}),
            &cwd,
            &[],
        ));
        assert!(!workspace_paths_allowed(
            "show_images",
            &json!({"paths":["../../Cargo.toml"]}),
            &cwd,
            &[],
        ));
        let args = json!({"sections":[{"component":"video","args":{"path":"Cargo.toml","poster":"../../Cargo.toml"}}]});
        assert!(!workspace_paths_allowed("show_dashboard", &args, &cwd, &[]));
    }

    #[test]
    fn show_images_allows_extra_image_roots_without_widening_other_tools() {
        let base = std::env::temp_dir().join(format!("keel-acp-img-{}", uuid::Uuid::new_v4()));
        let workspace = base.join("ws");
        let artifact_root = base.join("artifacts");
        let outside = base.join("outside");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&artifact_root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let shot = artifact_root.join("shot.png");
        let note = artifact_root.join("note.txt");
        let secret = outside.join("secret.png");
        std::fs::write(&shot, b"png").unwrap();
        std::fs::write(&note, b"txt").unwrap();
        std::fs::write(&secret, b"png").unwrap();

        let extra = vec![artifact_root.clone()];
        assert!(workspace_paths_allowed(
            "show_images",
            &json!({"paths":[shot]}),
            &workspace,
            &extra,
        ));
        assert!(workspace_paths_allowed(
            "show_images",
            &json!({"paths":[format!("file://{}", shot.display())]}),
            &workspace,
            &extra,
        ));
        assert!(!workspace_paths_allowed(
            "show_images",
            &json!({"paths":[note]}),
            &workspace,
            &extra,
        ));
        assert!(!workspace_paths_allowed(
            "show_images",
            &json!({"paths":[&secret]}),
            &workspace,
            &extra,
        ));
        assert!(!workspace_paths_allowed(
            "show_files",
            &json!({"paths":[shot]}),
            &workspace,
            &extra,
        ));
        assert!(!workspace_paths_allowed(
            "show_documents",
            &json!({"paths":[shot]}),
            &workspace,
            &extra,
        ));
        #[cfg(unix)]
        {
            let link = artifact_root.join("escape.png");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(!workspace_paths_allowed(
                "show_images",
                &json!({"paths":[link]}),
                &workspace,
                &extra,
            ));
        }

        let data = base.join("data");
        let ag_roots = extra_image_roots(Some(AcpProvider::Antigravity), Some(&data));
        let claude_roots = extra_image_roots(Some(AcpProvider::Claude), Some(&data));
        assert!(ag_roots.contains(&data.join("screenshots")));
        assert!(ag_roots.iter().any(|p| p.ends_with(".gemini/antigravity-cli/brain")));
        assert!(!claude_roots.iter().any(|p| p.ends_with(".gemini/antigravity-cli/brain")));

        let _ = std::fs::remove_dir_all(&base);
    }
}
