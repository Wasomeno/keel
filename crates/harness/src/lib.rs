//! Harness trait, the mock driver, and the in-process Keel driver.
//!
//! `run` returns a `'static` stream. The engine keeps [`ControlMsg`]'s sender.
//! The task that owns the run owns `controls.inbound`.

mod acp;
pub mod builtin_skills;
pub mod keel;
pub mod mcp_servers;
mod mock;
mod native;
mod verification;
mod teammate_notes;
pub use teammate_notes::revise_bot_note;

use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::Stream;
use keel_proto::{HarnessId, PermissionMode, UserInputAnswer};
use tokio::sync::mpsc;

pub use acp::{
    ACP_AGENT_DEFAULT, AcpHarness, AcpModelOptions, AcpOption, AcpProvider, AcpSession,
    AcpSessionReport,
};
pub use builtin_skills::{DOCUMENT_SKILLS, document_skills_root, ensure_builtin_skills};
pub use keel::{KeelProfile, PROJECT_AGENT_DIR, agent_dir, set_agent_dir};
pub use mcp_servers::{McpServer, McpTransport};
pub use mock::{MockHarness, Step};
pub use native::usage::provider_usage;
pub use native::{KeelHarness, LABEL_DESC, MEMORY_PREAMBLE, MEMORY_PROTO, MEMORY_UNAVAILABLE};

/// Most recent durable notes for the local teammate details view, newest first.
pub fn recent_bot_notes(dir: &std::path::Path) -> Result<Vec<String>, keel_optmem::OptMemError> {
    if !dir.join("LOG.txt").is_file() {
        return Ok(Vec::new());
    }
    let store = keel_optmem::OptMemStore::open_existing(dir, Default::default())?;
    let end = store.log_len()?;
    Ok(store.log_slice(end.saturating_sub(30), end)?
        .into_iter().rev().map(|entry| entry.format_line()).collect())
}

pub type AcpCardReport = Arc<dyn Fn(&serde_json::Value) -> Result<(), String> + Send + Sync>;

/// Reports a CLI session id and, when the CLI has one, its session file.
pub type SessionReport = Arc<dyn Fn(String, Option<String>) + Send + Sync>;

/// Why a driver could not start or continue a turn.
#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("harness is not installed at {path}: {hint}")]
    NotInstalled { path: PathBuf, hint: String },
    #[error("{0}")]
    Failed(String),
}

/// One signed-in check: an account or a provider of a CLI.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AuthAccount {
    /// The provider id (`anthropic`, `commandcode`, …).
    pub id: String,
    pub name: String,
    /// What signing in to it takes, for Settings. Empty for unlisted providers.
    pub hint: String,
    pub signed_in: bool,
    /// The stored credential's type (`oauth`, `api_key`), or why not.
    pub detail: String,
    /// Whether this provider supports browser/device OAuth sign-in.
    #[serde(default)]
    pub supports_oauth: bool,
    /// Whether the active credential is supplied by a process environment variable.
    #[serde(default)]
    pub from_env: bool,
}

/// Which wire standard a custom endpoint speaks. Maps to the catalog's
/// `openai-chat` and `anthropic-messages` protocols.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CustomProtocol {
    #[default]
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "anthropic")]
    Anthropic,
}

impl CustomProtocol {
    /// `None` or empty is the default (OpenAI); anything unknown is an error.
    pub fn parse(text: Option<&str>) -> Result<Self, String> {
        match text.map(str::trim).filter(|t| !t.is_empty()) {
            None | Some("openai") => Ok(Self::OpenAi),
            Some("anthropic") => Ok(Self::Anthropic),
            Some(other) => Err(format!("unknown protocol `{other}`")),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }
}

/// One of the user's own OpenAI- or Anthropic-compatible endpoints, saved
/// from Settings → Accounts. Each becomes its own catalog provider, `id`,
/// whose models are `<id>/<model>`. Holds no secret: the key, when there is
/// one, lives in the credential store under `id`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CustomEndpoint {
    /// Stable `custom-<slug>` id, made from the name when the endpoint is
    /// created and kept through renames. Empty only in the legacy
    /// single-endpoint file, which is migrated on load.
    #[serde(default)]
    pub id: String,
    /// Normalized base the route appends `/chat/completions` (OpenAI) or
    /// `/messages` (Anthropic) to.
    pub base_url: String,
    /// The wire standard. Files saved before this field existed are OpenAI.
    #[serde(default)]
    pub protocol: CustomProtocol,
    /// What Settings and the model picker call it. Required (and unique) for
    /// saved endpoints; the legacy file may lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Model ids the endpoint listed when it was saved.
    #[serde(default)]
    pub models: Vec<String>,
    /// Optional per-model context window sizes discovered from `/models`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub model_context_windows: std::collections::BTreeMap<String, u32>,
}

/// A saved custom endpoint as Settings lists it: never the key, only
/// whether one is stored.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SavedCustomEndpoint {
    #[serde(flatten)]
    pub endpoint: CustomEndpoint,
    pub has_key: bool,
}

/// The model picker label for `model_id` when it belongs to one of
/// `endpoints` (`<endpoint-id>/<model>`): that endpoint's label.
pub fn custom_model_label(model_id: &str, endpoints: &[CustomEndpoint]) -> Option<String> {
    let (prefix, _) = model_id.split_once('/')?;
    endpoints
        .iter()
        .find(|e| !e.id.is_empty() && e.id == prefix)
        .map(CustomEndpoint::label)
}

impl CustomEndpoint {
    /// What the model picker lists this endpoint's models under: the saved
    /// name, else the base URL's host, else "Custom".
    pub fn label(&self) -> String {
        if let Some(name) = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            return name.to_string();
        }
        let rest = self.base_url.split_once("://").map_or("", |(_, rest)| rest);
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host = match authority.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
            _ => authority,
        };
        if host.is_empty() {
            "Custom".to_string()
        } else {
            host.to_string()
        }
    }
}

/// What `GET {base}/models` answered: the base that worked and its model ids.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProbedModels {
    pub base_url: String,
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub model_context_windows: std::collections::BTreeMap<String, u32>,
}

/// A step of a [`Harness::sign_in`] the user has to see or act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInEvent {
    /// Finish in the browser at `url`; a local callback completes it.
    Browser { url: String },
    /// Enter `code` at `url` (GitHub's device flow).
    DeviceCode { code: String, url: String },
    /// What the login is doing now ("Enabling models...").
    Progress(String),
}

/// Run the CLI once in the temp dir, stdin closed, stdout and stderr
/// captured. `None` when it can't start or outlives `limit`.
pub(crate) async fn capture(
    exe: &std::path::Path,
    args: &[String],
    limit: std::time::Duration,
) -> Option<std::process::Output> {
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(args)
        .current_dir(std::env::temp_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().ok()?;
    tokio::time::timeout(
        limit,
        keel_tools::process::wait_with_output(child, 8 * 1024 * 1024),
    )
        .await
        .ok()?
        .ok()
}

/// A one-shot prompt that runs longer than this is killed.
pub(crate) const ONE_SHOT_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Model id the session spec stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelId(pub String);

/// One model a driver reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub id: ModelId,
    pub name: String,
}

/// A model together with its reasoning levels and optional context window,
/// returned in a single pass so callers avoid per-model catalog reloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelMetadata {
    pub model: Model,
    pub reasoning_levels: Vec<ReasoningLevel>,
    pub context_window: Option<u32>,
}

/// Reasoning level name. Empty means the driver default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReasoningLevel(pub String);

/// An image to hand the CLI with the first prompt of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentFile {
    pub path: PathBuf,
    pub mime: String,
    pub name: String,
}

impl AttachmentFile {
    /// Bounded even if the on-disk file is changed after attach or is an
    /// oversized legacy image. Reattaching it produces a safe vision preview.
    pub fn base64(&self) -> std::io::Result<String> {
        use std::io::{Error, ErrorKind, Read};
        use base64::Engine;
        let file = std::fs::File::open(&self.path)?;
        let meta = file.metadata()?;
        let limit = keel_proto::MAX_ATTACHMENT_VISION_BYTES;
        if !meta.is_file() || meta.len() > limit {
            return Err(Error::new(ErrorKind::InvalidData, "attachment is not a bounded image; attach it again"));
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize + 1);
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.is_empty() || bytes.len() as u64 > limit {
            return Err(Error::new(ErrorKind::InvalidData, "attachment is empty or too large; attach it again"));
        }
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    }
}

/// No path-only substitution: either every image reaches the vision route or
/// the turn reports why it could not be sent, before a model request begins.
pub fn inline_images(files: &[AttachmentFile], supports_images: bool) -> Result<Vec<(&AttachmentFile, String)>, HarnessError> {
    if !files.is_empty() && !supports_images {
        return Err(HarnessError::Failed("This model does not accept images. Choose a vision model.".into()));
    }
    if files.len() > keel_proto::MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(HarnessError::Failed("Too many images. Attach at most 10 per message.".into()));
    }
    files.iter().map(|file| {
        let data=file.base64().map_err(|_|HarnessError::Failed(format!("Could not send image ‘{}’. Attach it again.", file.name)))?;
        Ok((file, data))
    }).collect()
}

/// Id the CLI uses for its own session file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSessionId(pub String);

/// What the engine sends the task that owns the child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlMsg {
    Steer {
        text: String,
    },
    Interrupt,
    Answer {
        answers: Vec<UserInputAnswer>,
    },
    /// Change the policy used for the next tool permission check.
    SetPermission(PermissionMode),
    /// Stop one subagent of the run by its `subagent_id`; the run and the
    /// other subagents keep going. Drivers without per-subagent control
    /// ignore it.
    StopSubagent {
        id: String,
    },
}

/// Receiver half. It moves into the child task inside [`Harness::run`].
pub struct RunControls {
    pub inbound: mpsc::UnboundedReceiver<ControlMsg>,
}

/// Arguments for one run. Later steers arrive on [`RunControls`].
pub struct SessionSpec {
    pub cwd: PathBuf,
    pub model: ModelId,
    pub reasoning: Option<ReasoningLevel>,
    pub resume: Option<NativeSessionId>,
    /// The Send, or a steer promoted while the session is idle.
    pub initial_text: String,
    /// Turns this participant missed in a shared chat (the other
    /// participants' messages since its last turn), as one compact block.
    /// Pushed into the harness history out of sight of the transcript.
    pub chat_context: Option<String>,
    /// Immutable parent transcript excerpt, seeded in each new sidechat history.
    pub sidechat_context: Option<String>,
    /// Teammates this participant can address with `@Name` in a shared
    /// chat. Rendered as an out-of-band roster; never shown in the transcript.
    pub available_bots: Option<String>,
    /// Teammates available for parallel calls via the `agent`
    /// tool (replacing generic built-in subagents).
    pub team_bots: Vec<TeamBotSpec>,
    /// Out-of-band instruction injected when the user addressed multiple teammates
    /// in one message so the coordinator dispatches them in parallel.
    pub team_dispatch: Option<String>,
    /// Images on the Send, resolved to files on this device.
    pub attachments: Vec<AttachmentFile>,
    /// The engine stores the CLI session file. Drivers that have none ignore it.
    pub report_session: Option<SessionReport>,
    /// Commit the external conversation binding before ACP may send or continue a prompt.
    pub report_acp_session: Option<AcpSessionReport>,
    /// Receives validated output directly from the host's Keel UI server.
    pub report_acp_card: Option<AcpCardReport>,
    /// Report token usage events (including idle cache warming).
    pub report_usage: Option<Arc<dyn Fn(keel_proto::TokenUsage) + Send + Sync>>,
    /// Keel's data folder. Session files and per-run extensions (chat cards,
    /// permission gate) go here, whether or not the browser is wired up.
    pub data_dir: Option<PathBuf>,
    /// When set, every driver injects Keel's browser MCP at this socket, in
    /// its own dialect (see [`browser_mcp`]).
    pub browser_sock: Option<PathBuf>,
    /// The chat this run belongs to. The browser shim sends it with each
    /// call so the pane gives every chat its own tab and queue.
    pub browser_chat: Option<String>,
    /// The chat this run belongs to, if known.
    pub chat_id: Option<String>,
    /// Picked by the user; drivers map it onto the CLI's own flags.
    pub permission: PermissionMode,
    /// Plan mode for this run. Off unless the chat saved it. It narrows
    /// tools; it does not change [`Self::permission`].
    pub plan_mode: bool,
    /// The chat's project, when it has one: its folders in scope as named
    /// roots, the first being `cwd`. Drivers tell the agent about them out of
    /// sight of the chat and, where the CLI can, allow them as working dirs.
    pub project: Option<ProjectRoots>,
    /// Opt-in: extended prompt cache retention.
    pub longer_cache: bool,
    /// Keep prompt cache warm between turns (cacheWarming: "idle" vs "streaming").
    pub keep_cache_warm: bool,
    /// Idle eviction timeout in seconds (default: 15 min).
    pub idle_eviction_timeout_secs: Option<u32>,
    /// True when the chat runs in Keel's isolated per-chat scratch directory
    /// rather than a user project folder.
    pub scratch: bool,
    /// True for teammate DMs so file, search, and shell tools can access explicit
    /// external paths while defaulting relative paths to the scratch `cwd`.
    pub allow_external_paths: bool,
    /// Persistent teammate identity and isolated OptMem directory for a teammate DM.
    pub bot: Option<BotSessionSpec>,
    /// True only for Dr. Keelee, exposing `create_bot`, `list_bots`, `update_bot`, and `delete_bot`.
    pub bot_creator: bool,
    /// Independent of the provider and file permissions.
    pub direct_teammate: bool,
}

/// Identity and isolated OptMem path for a teammate DM session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotSessionSpec {
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub system_prompt: String,
    pub anti_jobs: Vec<String>,
    pub memory_dir: PathBuf,
}

/// A teammate available to a chat for parallel calls via the
/// `agent` tool, replacing generic built-in subagents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamBotSpec {
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub system_prompt: String,
    pub anti_jobs: Vec<String>,
    pub model: Option<String>,
    pub reasoning: Option<ReasoningLevel>,
}

impl TeamBotSpec {
    /// Effective system prompt combining identity, role, instructions, and anti-jobs.
    pub fn effective_system_prompt(&self) -> String {
        let mut out = format!("You are {}, a specialized Keel teammate.", self.name.trim());
        if !self.tagline.trim().is_empty() {
            out.push_str(&format!("\nRole: {}", self.tagline.trim()));
        }
        if !self.system_prompt.trim().is_empty() {
            out.push_str("\n\n");
            out.push_str(self.system_prompt.trim());
        }
        let anti: Vec<&str> = self
            .anti_jobs
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !anti.is_empty() {
            out.push_str("\n\n## Anti-jobs (never do these)\n");
            for rule in anti {
                out.push_str("- ");
                out.push_str(rule);
                out.push('\n');
            }
        }
        out
    }
}

/// A project's folders as the agent sees them (see [`SessionSpec::project`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectRoots {
    pub name: String,
    /// `(alias, absolute path)`, primary first.
    pub roots: Vec<(String, String)>,
}

/// True when a tool name (or a longer tool title containing it) spawns a
/// subagent: a whole-name match on the normalized name (`task`, `agent`,
/// `spawn_subagent`, …), or a standalone spawn word inside a longer title.
pub fn is_spawn_tool(name: &str) -> bool {
    let lower = name.to_lowercase();
    let norm = lower.replace(['-', ' ', '_'], "");
    if matches!(
        norm.as_str(),
        "task"
            | "agent"
            | "subagent"
            | "startsubagent"
            | "invokesubagent"
            | "spawnagent"
            | "spawnsubagent"
            | "spawnsubagents"
    ) {
        return true;
    }
    lower
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| {
            matches!(
                word,
                "start_subagent"
                    | "invoke_subagent"
                    | "spawn_agent"
                    | "spawn_subagent"
                    | "spawn_subagents"
            )
        })
}

/// A spawn call's `(name, description)` from its arguments: an object or a
/// JSON-encoded string.
pub fn spawn_meta(args: &serde_json::Value) -> (Option<String>, Option<String>) {
    let parsed;
    let args = match args.as_str() {
        Some(text) => {
            parsed = serde_json::from_str::<serde_json::Value>(text).unwrap_or_default();
            &parsed
        }
        None => args,
    };
    let field = |keys: &[&str]| {
        keys.iter().find_map(|key| {
            args.get(*key)?
                .as_str()
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        })
    };
    (
        field(&["agent", "name", "agent_name", "subagent_type", "role"]),
        field(&["description", "task", "prompt", "goal"]),
    )
}

/// One of Keel’s browser pane tools, with an MCP server prefix or a bare `browser_…`.
pub fn is_browser_tool(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase().replace('-', "_");
    n.contains(&BROWSER_MCP_NAME.replace('-', "_")) || n.starts_with("browser_")
}

/// Match only the known built-in Design Bank tools; a user MCP with a
/// similarly named tool does not inherit read-only built-in permissions.
pub fn is_design_bank_tool(name: &str) -> bool {
    let name = name.trim();
    let Some((server, tool)) = name.rsplit_once("__") else {
        return false;
    };
    let server = server.strip_prefix("mcp__").unwrap_or(server);
    (server == DESIGN_BANK_MCP_NAME || server == "keel_design_bank")
        && keel_proto::DESIGN_BANK_TOOLS.contains(&tool)
}

/// `detail` for a browser tool: the arguments that name what it acts on, as
/// compact JSON (`{"url":…}`, `{"selector":…,"text":…}`), so the row can say
/// "Clicked …" or "Typed … in …". Text typed into a password-like field is
/// masked here, before it is stored.
pub fn browser_detail(input: &serde_json::Value) -> String {
    use serde_json::Value;
    let cut = |s: &str, n: usize| -> String {
        if s.chars().count() <= n {
            s.to_string()
        } else {
            s.chars().take(n).collect::<String>() + "…"
        }
    };
    let mut out = serde_json::Map::new();
    let selector = input
        .get("selector")
        .cloned()
        .and_then(|v| v.as_str().map(str::to_string));
    for (key, cap) in [
        ("url", 160usize),
        ("selector", 80),
        ("text", 60),
        ("to", 20),
        ("key", 30),
        ("value", 60),
        ("ref", 16),
        ("level", 12),
        ("mode", 12),
    ] {
        if let Some(Value::String(s)) = input.get(key).cloned() {
            if s.is_empty() {
                continue;
            }
            let s = if matches!(key, "text" | "value")
                && selector.as_deref().is_some_and(secret_field)
            {
                "•".repeat(s.chars().count().clamp(4, 8))
            } else {
                cut(&s, cap)
            };
            out.insert(key.to_string(), Value::String(s));
        }
    }
    for key in ["x", "y", "dx", "dy"] {
        match input.get(key).cloned() {
            Some(Value::Number(n)) => {
                out.insert(key.to_string(), Value::Number(n));
            }
            _ => {}
        }
    }
    // select_option's values read as one value; upload paths by file name.
    let list = |key: &str| -> Option<Vec<String>> {
        match input.get(key).cloned()? {
            Value::Array(items) => Some(
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
            ),
            Value::String(s) => serde_json::from_str::<Vec<String>>(&s)
                .ok()
                .or(Some(vec![s])),
            _ => None,
        }
        .filter(|v: &Vec<String>| !v.is_empty())
    };
    if !out.contains_key("value")
        && let Some(values) = list("values")
    {
        out.insert(
            "value".to_string(),
            Value::String(cut(&values.join(", "), 60)),
        );
    }
    if let Some(paths) = list("paths") {
        let names: Vec<&str> = paths
            .iter()
            .map(|p| p.rsplit('/').next().unwrap_or(p))
            .collect();
        out.insert(
            "paths".to_string(),
            Value::String(cut(&names.join(", "), 80)),
        );
    }
    for key in ["timeout_ms", "seconds"] {
        if let Some(Value::Number(n)) = input.get(key).cloned() {
            out.insert(key.to_string(), Value::Number(n));
        }
    }
    for key in ["submit", "full_page", "accept", "double"] {
        if let Some(Value::Bool(b)) = input.get(key).cloned() {
            out.insert(key.to_string(), Value::Bool(b));
        }
    }
    if out.is_empty() {
        String::new()
    } else {
        Value::Object(out).to_string()
    }
}

/// A selector that looks like a password, PIN or one-time-code field.
pub fn secret_field(selector: &str) -> bool {
    let s = selector.to_ascii_lowercase();
    [
        "pass",
        "pwd",
        "secret",
        "otp",
        "one-time-code",
        "cvv",
        "cvc",
        "pin\"",
        "pin]",
        "#pin",
        "[name=pin",
    ]
    .iter()
    .any(|k| s.contains(k))
}

/// [`tool_detail`], or [`browser_detail`] for a browser tool.
pub fn tool_detail_for(name: &str, input: &serde_json::Value) -> String {
    if name == "script" {
        return "script".to_string();
    }
    if name == "script_tools" {
        if let Some(server) = input.get("server").and_then(|v| v.as_str()) {
            return format!("{server} tools");
        }
        let mut names = Vec::new();
        if let Some(single) = input
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            names.push(single);
        }
        if let Some(items) = input.get("names").and_then(|v| v.as_array()) {
            for item in items.iter().filter_map(|v| v.as_str()) {
                let trimmed = item.trim();
                if !trimmed.is_empty() && !names.contains(&trimmed) {
                    names.push(trimmed);
                }
            }
        }
        return if names.is_empty() {
            "script tools".to_string()
        } else {
            names.join(", ")
        };
    }
    if is_browser_tool(name) {
        let detail = browser_detail(input);
        if !detail.is_empty() {
            return detail;
        }
    }
    tool_detail(input)
}

/// Agent-written progress label from tool args (`label`, else Antigravity
/// `toolAction`). Empty when missing or looking like a raw command.
pub fn tool_label(input: &serde_json::Value) -> String {
    for key in ["label", "toolAction"] {
        if let Some(raw) = input.get(key).and_then(|v| v.as_str()) {
            let cleaned = sanitize_label(raw);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    String::new()
}

/// Keep a short human label; drop command-like or empty text.
pub fn sanitize_label(raw: &str) -> String {
    let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = keel_proto::trim_progress_label(&text);
    if text.is_empty() {
        return String::new();
    }

    // Check if the entire string is wrapped in backticks (e.g. `rg oncycle` or `bad`).
    let is_entirely_backticked = text.starts_with('`') && text.ends_with('`') && text.len() >= 2;
    let stripped = text.replace('`', "");
    let stripped = stripped.trim();
    if stripped.is_empty() {
        return String::new();
    }

    // If the entire text was a single backticked token or command, drop it.
    if is_entirely_backticked && (!stripped.contains(' ') || looks_like_command(stripped)) {
        return String::new();
    }

    if looks_like_command(stripped) {
        return String::new();
    }

    if stripped.starts_with('/') || stripped.starts_with("~/") || stripped.starts_with("./") {
        return String::new();
    }

    // A bare file path (slash, no spaces, ASCII path characters) is a command/target, e.g. "src/lib.rs".
    // Natural non-ASCII phrases with slashes (e.g. Japanese "認証/認可フローの確認") are preserved.
    if stripped.contains('/') && !stripped.contains(' ') {
        let is_ascii_path = stripped
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'));
        if is_ascii_path {
            return String::new();
        }
    }

    // Cap at 80 characters cleanly (60 for unspaced tokens).
    let max_chars = if stripped.contains(' ') { 80 } else { 60 };
    if stripped.chars().count() > max_chars {
        if !stripped.contains(' ') {
            let is_all_ascii = stripped.chars().all(|c| c.is_ascii());
            if is_all_ascii {
                return String::new();
            }
            let head: String = stripped.chars().take(max_chars).collect();
            return keel_proto::trim_progress_label(&head).to_string();
        }
        let head: String = stripped.chars().take(max_chars).collect();
        let trimmed = head.rfind(' ').map(|ix| &head[..ix]).unwrap_or(&head);
        return keel_proto::trim_progress_label(trimmed).to_string();
    }

    stripped.to_string()
}

fn looks_like_command(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.starts_with("--") || trimmed.starts_with('-') {
        return true;
    }
    if trimmed.contains("&&")
        || trimmed.contains("||")
        || trimmed.contains(" | ")
        || trimmed.contains("; ")
    {
        return true;
    }
    let first_word = trimmed.split_whitespace().next().unwrap_or("");
    const COMMAND_BINARIES: &[&str] = &[
        "rg", "grep", "find", "cat", "ls", "cd", "pwd", "echo", "env", "export", "cargo", "rustc",
        "pnpm", "npm", "yarn", "bun", "git", "gh", "glab", "python", "python3", "pip", "uv",
        "pytest", "node", "curl", "wget", "bash", "sh", "zsh", "rm", "cp", "mv", "mkdir", "touch",
        "chmod", "chown", "kill", "ps", "sed", "awk", "diff", "make", "docker", "kubectl",
    ];
    if COMMAND_BINARIES.contains(&first_word) {
        return true;
    }
    false
}

#[cfg(test)]
mod label_tests {
    use super::{sanitize_label, tool_label};
    use serde_json::json;

    #[test]
    fn sanitize_keeps_phrases_and_drops_commands() {
        assert_eq!(
            sanitize_label("Reading the on/off cycle logic"),
            "Reading the on/off cycle logic"
        );
        assert_eq!(
            sanitize_label("Reading the on/off cycle logic..."),
            "Reading the on/off cycle logic"
        );
        assert_eq!(
            sanitize_label("Reading the on/off cycle logic…"),
            "Reading the on/off cycle logic"
        );
        assert_eq!(
            sanitize_label("Reading the on/off cycle logic."),
            "Reading the on/off cycle logic"
        );
        assert_eq!(
            sanitize_label("Checking v1.2 config"),
            "Checking v1.2 config"
        );
        assert_eq!(
            sanitize_label("Checking v1.2 config..."),
            "Checking v1.2 config"
        );
        assert_eq!(
            sanitize_label("  Searching payroll code  "),
            "Searching payroll code"
        );
        assert!(sanitize_label("").is_empty());
        assert!(sanitize_label("`rg oncycle`").is_empty());
        assert!(sanitize_label("rg --type rust oncycle").is_empty());
        assert!(
            sanitize_label("pwd && git remote get-url origin && glab --version && glab repo view")
                .is_empty()
        );
        assert!(sanitize_label("glab repo view --json pathWithNamespace").is_empty());
        assert_eq!(
            sanitize_label("Getting the gitlab issues in this project"),
            "Getting the gitlab issues in this project"
        );
        assert!(sanitize_label("/Users/kevin/Codes/keel").is_empty());
        assert!(sanitize_label("~/Codes/keel").is_empty());
        assert!(sanitize_label("./src/lib.rs").is_empty());
        assert!(sanitize_label("src/lib.rs").is_empty());
        assert!(sanitize_label(&"x".repeat(61)).is_empty());
        // Resilient preservation: inline backticks stripped, CLI flags in phrases kept, CJK with slashes kept
        assert_eq!(
            sanitize_label("Checking `StepSwap` timing"),
            "Checking StepSwap timing"
        );
        assert_eq!(
            sanitize_label("Testing --dry-run option"),
            "Testing --dry-run option"
        );
        assert_eq!(
            sanitize_label("Updating parser -- handling errors"),
            "Updating parser -- handling errors"
        );
        assert_eq!(
            sanitize_label("認証/認可フローの確認"),
            "認証/認可フローの確認"
        );
    }

    #[test]
    fn tool_label_prefers_label_then_tool_action() {
        assert_eq!(
            tool_label(&json!({"label": "Reading the on/off cycle logic", "path": "a.rs"})),
            "Reading the on/off cycle logic"
        );
        assert_eq!(
            tool_label(&json!({"toolAction": "Inspecting payroll state transitions"})),
            "Inspecting payroll state transitions"
        );
        assert_eq!(
            tool_label(&json!({"label": "`bad`", "toolAction": "Searching oncycle"})),
            "Searching oncycle"
        );
        assert!(tool_label(&json!({"command": "ls"})).is_empty());
    }
}

/// What a tool call works on, for its row: the file, command, pattern, query
/// or URL in its input, on
/// one line with the home dir as `~`. Empty when there is none.
pub fn tool_detail(input: &serde_json::Value) -> String {
    const KEYS: [&str; 10] = [
        "file_path",
        "path",
        "filePath",
        "notebook_path",
        "command",
        "cmd",
        "pattern",
        "query",
        "block_id",
        "text",
    ];
    let text = |v: &serde_json::Value| -> Option<String> {
        Some(
            v.as_str()?
                .trim()
                .lines()
                .next()
                .unwrap_or_default()
                .to_string(),
        )
        .filter(|s| !s.is_empty())
    };
    let Some(raw) = KEYS
        .iter()
        .chain(&["url"])
        .find_map(|key| text(&input[*key]))
    else {
        return String::new();
    };
    let raw = match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && raw.starts_with(&home) => {
            format!("~{}", &raw[home.len()..])
        }
        _ => raw,
    };
    raw.chars().take(200).collect()
}

/// ACP kind inferred from a tool name when the harness omits `kind`, or sent
/// only a generic `other`. The last path segment is the name (`mcp__server__read`
/// → `read`). Returns the lowercase ACP kind.
pub fn kind_from_name(name: &str) -> Option<&'static str> {
    let base = name.strip_prefix("Running ").unwrap_or(name);
    let base = base.rsplit("__").next().unwrap_or(base);
    let base = base.rsplit(['/', ':']).next().unwrap_or(base);
    let n = base.to_ascii_lowercase().replace(['-', ' '], "_");
    if matches!(
        n.as_str(),
        "memory_read" | "memory_write" | "bot_note" | "bot_recall" | "bot_zoom" | "bot_forget"
    ) {
        return Some("memory");
    }
    if is_plan_name(&n) {
        return Some("plan");
    }
    if n == "bash" || n == "shell" || n == "script" || n.starts_with("exec") {
        return Some("execute");
    }
    if n == "script_tools" {
        return Some("search");
    }
    if n.starts_with("read") || n.starts_with("view") || n == "cat" {
        return Some("read");
    }
    if n == "grep"
        || n.starts_with("grep_")
        || n == "glob"
        || n.starts_with("glob_")
        || n.starts_with("search")
        || n == "find"
        || n.starts_with("find_")
        || n == "ls"
        || n == "list"
        || n == "list_dir"
        || n.starts_with("list_")
    {
        return Some("search");
    }
    if n == "edit"
        || n.starts_with("edit_")
        || n == "write"
        || n.starts_with("write_")
        || n == "apply_patch"
        || n.starts_with("apply_patch")
        || n.starts_with("str_replace")
    {
        return Some("edit");
    }
    if n.starts_with("web") || n == "fetch" || n.starts_with("fetch_") {
        return Some("fetch");
    }
    None
}

fn is_plan_name(n: &str) -> bool {
    matches!(
        n,
        "todowrite"
            | "todo_write"
            | "enterplanmode"
            | "enter_plan_mode"
            | "exitplanmode"
            | "exit_plan_mode"
            | "plan"
    ) || n.starts_with("todo_write")
        || n.starts_with("todowrite")
}

/// Plan rows from an `entries` array, a `plan` array, or a
/// TodoWrite `todos` / `tasks` object. Empty when nothing structured is there.
pub fn plan_entries(value: &serde_json::Value) -> Vec<keel_proto::PlanEntry> {
    let items = value
        .as_array()
        .or_else(|| value.get("entries").and_then(|v| v.as_array()))
        .or_else(|| value.get("plan").and_then(|v| v.as_array()))
        .or_else(|| value.get("todos").and_then(|v| v.as_array()))
        .or_else(|| value.get("tasks").and_then(|v| v.as_array()));
    let Some(items) = items else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            if let Some(text) = item.as_str().filter(|text| !text.is_empty()) {
                return Some(keel_proto::PlanEntry {
                    content: text.to_string(),
                    status: "pending".to_string(),
                    priority: None,
                });
            }
            let content = ["content", "text", "step", "title"]
                .iter()
                .find_map(|key| item[key].as_str().filter(|text| !text.is_empty()))?;
            let status = match item["status"].as_str().unwrap_or("pending") {
                "inProgress" | "in_progress" | "running" => "in_progress",
                "completed" | "done" | "complete" => "completed",
                "cancelled" | "canceled" => "cancelled",
                "pending" | "todo" => "pending",
                other => other,
            };
            Some(keel_proto::PlanEntry {
                content: content.to_string(),
                status: status.to_string(),
                priority: item["priority"]
                    .as_str()
                    .filter(|p| !p.is_empty())
                    .map(str::to_string),
            })
        })
        .collect()
}

/// At most ten streaming output updates a second for one tool.
#[derive(Debug, Default)]
pub struct ProgressGate {
    last: HashMap<String, Instant>,
}

impl ProgressGate {
    const GAP: Duration = Duration::from_millis(100);

    pub fn allow(&mut self, tool_id: &str) -> bool {
        self.allow_at(tool_id, Instant::now())
    }

    pub fn allow_at(&mut self, tool_id: &str, now: Instant) -> bool {
        if let Some(then) = self.last.get(tool_id)
            && now.saturating_duration_since(*then) < Self::GAP
        {
            return false;
        }
        self.last.insert(tool_id.to_string(), now);
        true
    }
}

/// Images in tool-result content blocks, as `data:` URIs, plus files a
/// result names with `Saved to <absolute path>` (Keel's browser screenshot
/// says where it saved the PNG). Handles MCP / ACP image blocks (also
/// wrapped in ACP `{"type":"content"}`), Claude base64 `source` blocks and
/// image `resource` blobs.
pub fn content_images(parts: &[serde_json::Value]) -> Vec<String> {
    let mut out = Vec::new();
    for part in parts {
        let part = if part["type"] == "content" && part["content"].is_object() {
            &part["content"]
        } else {
            part
        };
        let data_uri = |mime: Option<&str>, data: Option<&str>| {
            data.filter(|d| !d.is_empty())
                .map(|d| format!("data:{};base64,{d}", mime.unwrap_or("image/png")))
        };
        let found = match part["type"].as_str() {
            Some("image") => data_uri(
                part["mimeType"].as_str().or(part["mime_type"].as_str()),
                part["data"].as_str(),
            )
            .or_else(|| {
                data_uri(
                    part["source"]["media_type"].as_str(),
                    part["source"]["data"].as_str(),
                )
            }),
            Some("resource")
                if part["resource"]["mimeType"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("image/")) =>
            {
                data_uri(
                    part["resource"]["mimeType"].as_str(),
                    part["resource"]["blob"].as_str(),
                )
            }
            Some("text") => {
                out.extend(saved_paths(part["text"].as_str().unwrap_or_default()));
                None
            }
            _ => None,
        };
        out.extend(found);
    }
    out
}

/// Absolute image paths after `Saved to ` in `text`.
pub fn saved_paths(text: &str) -> Vec<String> {
    text.match_indices("Saved to ")
        .filter_map(|(at, needle)| {
            let rest = &text[at + needle.len()..];
            let path: String = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '`' && *c != '"')
                .collect();
            let path = path.trim_end_matches(['.', ',', ';', ')']).to_string();
            let lower = path.to_ascii_lowercase();
            (path.starts_with('/')
                && [".png", ".jpg", ".jpeg", ".gif", ".webp"]
                    .iter()
                    .any(|e| lower.ends_with(e)))
            .then_some(path)
        })
        .collect()
}

// Keep these re-exports for callers; wire identities are defined in keel-proto.
pub use keel_proto::mcp::{
    BROWSER_MCP_NAME, DESIGN_BANK_MCP_NAME, DESIGN_FRAMES_MCP_NAME, UI_MCP_NAME,
};

/// Bare host tools already available for research while Plan mode is on.
/// MCP tools never inherit these permissions just by matching a tool name.
pub fn plan_readonly_tools() -> &'static [&'static str] {
    &[
        "read",
        "read_file",
        "grep",
        "find",
        "ls",
        "list",
        "list_dir",
        "glob",
        "search",
        "memory_read",
        "cat",
        "web_search",
        "web_fetch",
        "fetch",
        "view_image",
        "skill",
        "ask_user_questions",
        keel_core::AGENT_TOOL_NAME,
        keel_core::SPAWN_TOOL_NAME,
    ]
}

fn is_bare_plan_tool(name: &str) -> bool {
    !name.contains("__") && !name.contains(['/', ':'])
}

fn plan_mcp_name(name: &str) -> Option<(&'static str, &str)> {
    let name = name.trim();
    let name = name.strip_prefix("mcp__").unwrap_or(name);
    let (server, tool) = name.split_once("__")?;
    let (canonical, tools): (&str, &[&str]) = match server {
        BROWSER_MCP_NAME | "keel_browser" => (BROWSER_MCP_NAME, &keel_proto::mcp::BROWSER_TOOLS),
        DESIGN_BANK_MCP_NAME | "keel_design_bank" => (DESIGN_BANK_MCP_NAME, &keel_proto::DESIGN_BANK_TOOLS),
        DESIGN_FRAMES_MCP_NAME | "keel_design_frames" => {
            (DESIGN_FRAMES_MCP_NAME, &keel_proto::design_frames::TOOLS)
        }
        keel_proto::modeling::MCP_NAME | "keel_modeling" => {
            (keel_proto::modeling::MCP_NAME, &keel_proto::modeling::TOOLS)
        }
        UI_MCP_NAME | "keel_ui" => (UI_MCP_NAME, &keel_proto::UI_TOOLS),
        _ => return None,
    };
    tools.contains(&tool).then_some((canonical, tool))
}

/// The tool's own name: the last `__` segment, lowercase, dashes as underscores.
pub fn tool_base(name: &str) -> String {
    let base = name.rsplit("__").next().unwrap_or(name);
    let base = base.rsplit(['/', ':']).next().unwrap_or(base);
    base.trim().to_ascii_lowercase().replace('-', "_")
}

/// Whether Plan mode lets this tool run. UI cards (including `show_plan`) are
/// allowed. Edit, write, shell, exec, memory write, and browser click or type
/// are not.
fn is_readonly_design_frames_tool(name: &str) -> bool {
    let Some((server, name)) = name.trim().rsplit_once("__") else {
        return false;
    };
    matches!(
        server.strip_prefix("mcp__").unwrap_or(server),
        DESIGN_FRAMES_MCP_NAME | "keel_design_frames"
    ) && matches!(name, "frame_list" | "frame_inspect" | "frame_preview")
}

/// Discovery allowlist: real MCP tools are scoped to a Keel-owned server.
pub fn plan_mode_allows(name: &str) -> bool {
    if let Some((server, tool)) = plan_mcp_name(name) {
        return match server {
            // Navigation and app-owned captures remain available for research.
            BROWSER_MCP_NAME => matches!(
                tool,
                "browser_navigate" | "browser_snapshot" | "browser_screenshot" | "browser_console"
            ),
            DESIGN_BANK_MCP_NAME => matches!(tool, "design_search" | "design_view" | "design_inspect"),
            DESIGN_FRAMES_MCP_NAME => keel_proto::design_frames::FrameOp::from_tool(tool)
                .is_some_and(keel_proto::design_frames::FrameOp::allowed_in_plan),
            keel_proto::modeling::MCP_NAME => matches!(tool, "model_inspect" | "model_preview"),
            UI_MCP_NAME => true,
            _ => false,
        };
    }
    if !is_bare_plan_tool(name) {
        return false;
    }
    let bare = tool_base(name);
    keel_proto::UI_TOOLS.contains(&bare.as_str()) || plan_readonly_tools().contains(&bare.as_str())
}

/// Execution uses the same identity check as discovery, then rejects the
/// state-changing console operation. Omitting clear reads the existing log.
fn plan_mode_allows_call(name: &str, args: &serde_json::Value) -> bool {
    plan_mode_allows(name)
        && !(plan_mcp_name(name) == Some((BROWSER_MCP_NAME, "browser_console"))
            && args["clear"].as_bool() == Some(true))
}

/// Told to the agent only while Plan mode is on.
pub const PLAN_MODE_PROMPT: &str = include_str!("../../../prompts/plan-mode.md").trim_ascii_end();

/// Told to the agent only when the chat runs in a no-project scratch folder.
pub const SCRATCH_PROMPT: &str = include_str!("../../../prompts/scratch.md").trim_ascii_end();

/// Told to a teammate DM so it keeps relative paths in scratch while having full
/// access to explicit paths mentioned by the user.
pub const BOT_DM_PROMPT: &str = include_str!("../../../prompts/bot-dm.md").trim_ascii_end();

/// The `keel_cards` prompt section, added on turns whose tools include the
/// cards. The tools' own descriptions say how to call each one; this says
/// when a card beats writing the same thing yourself.
pub const UI_CARDS_PROMPT: &str = include_str!("../../../prompts/cards.md").trim_ascii_end();

/// The stdio MCP server behind Keel's browser pane:
/// `<keel exe> mcp-browser --socket <sock>`, registered by Keel’s native agent.
///
/// `env` carries the per-launch socket token and the chat id. Each dialect
/// hands it only to the shim's own environment, never to argv, and the
/// struct's `Debug` redacts the token.
#[derive(Clone, PartialEq, Eq)]
pub struct BrowserMcp {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl std::fmt::Debug for BrowserMcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env: Vec<(&str, &str)> = self
            .env
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str(),
                    if k == BROWSER_TOKEN_ENV || k == DESIGN_FRAMES_TOKEN_ENV {
                        "<redacted>"
                    } else {
                        v.as_str()
                    },
                )
            })
            .collect();
        f.debug_struct("BrowserMcp")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &env)
            .finish()
    }
}

/// Env var the shim reads its socket token from.
pub const BROWSER_TOKEN_ENV: &str = "KEEL_BROWSER_TOKEN";
/// Env var naming the chat the shim works for.
pub const BROWSER_CHAT_ENV: &str = "KEEL_BROWSER_CHAT";

static BROWSER_TOKEN: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// The engine sets the browser socket's per-launch token once at startup.
pub fn set_browser_token(token: &str) {
    if let Ok(mut slot) = BROWSER_TOKEN.write() {
        *slot = Some(token.to_string()).filter(|t| !t.is_empty());
    }
}

fn browser_token() -> Option<String> {
    BROWSER_TOKEN.read().ok().and_then(|t| t.clone())
}

/// `None` without a socket or when Keel cannot name its own executable; the
/// run then goes ahead without browser tools.
pub fn browser_mcp(sock: Option<&std::path::Path>, chat: Option<&str>) -> Option<BrowserMcp> {
    let sock = sock?;
    // `KEEL_BROWSER_MCP_EXE` names the Keel binary when this process isn't
    // one (live harness tests run from the test binary).
    let exe = std::env::var_os("KEEL_BROWSER_MCP_EXE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())?;
    let mut env = Vec::new();
    if let Some(token) = browser_token() {
        env.push((BROWSER_TOKEN_ENV.to_string(), token));
    }
    if let Some(chat) = chat.filter(|c| !c.is_empty()) {
        env.push((BROWSER_CHAT_ENV.to_string(), chat.to_string()));
    }
    Some(BrowserMcp {
        command: exe.to_string_lossy().into_owned(),
        args: vec![
            "mcp-browser".to_string(),
            "--socket".to_string(),
            sock.to_string_lossy().into_owned(),
        ],
        env,
    })
}

/// The Design Bank shares browser capture and the local engine, but starts
/// a distinct MCP process that advertises only the design tools.
pub fn design_bank_mcp(browser: &BrowserMcp) -> BrowserMcp {
    let mut design = browser.clone();
    design.args[0] = "mcp-design-bank".to_string();
    design
}

/// Credential unique to the originating chat, never passed on the command line.
pub const DESIGN_FRAMES_TOKEN_ENV: &str = "KEEL_DESIGN_FRAMES_TOKEN";
static DESIGN_FRAMES_TOKENS: std::sync::LazyLock<
    std::sync::RwLock<std::collections::HashMap<String, String>>,
> = std::sync::LazyLock::new(Default::default);

pub fn set_design_frames_token(chat: &str, token: &str) {
    if chat.is_empty() {
        return;
    }
    if let Ok(mut tokens) = DESIGN_FRAMES_TOKENS.write() {
        if token.is_empty() {
            tokens.remove(chat);
        } else {
            tokens.insert(chat.to_string(), token.to_string());
        }
    }
}

pub fn design_frames_mcp(browser: &BrowserMcp) -> Option<BrowserMcp> {
    let (_, chat) = browser
        .env
        .iter()
        .find(|(key, value)| key == BROWSER_CHAT_ENV && !value.is_empty())?;
    let token = DESIGN_FRAMES_TOKENS.read().ok()?.get(chat)?.clone();
    let mut args = browser.args.clone();
    *args.first_mut()? = "mcp-design-frames".into();
    Some(BrowserMcp {
        command: browser.command.clone(),
        args,
        env: vec![
            (BROWSER_CHAT_ENV.into(), chat.clone()),
            (DESIGN_FRAMES_TOKEN_ENV.into(), token),
        ],
    })
}

#[cfg(test)]
mod design_frames_mcp_tests {
    use super::*;

    #[test]
    fn frame_shim_gets_only_its_scoped_token_and_redacts_it() {
        let chat = "frame-registration-test";
        let browser = BrowserMcp {
            command: "keel".into(),
            args: vec![
                "mcp-browser".into(),
                "--socket".into(),
                "browser.sock".into(),
            ],
            env: vec![
                (BROWSER_CHAT_ENV.into(), chat.into()),
                (BROWSER_TOKEN_ENV.into(), "browser-wide-test-secret".into()),
            ],
        };
        assert!(design_frames_mcp(&browser).is_none());
        set_design_frames_token(chat, "scoped-test-secret");
        let frames = design_frames_mcp(&browser).unwrap();
        set_design_frames_token(chat, "");
        assert_eq!(
            frames.args,
            ["mcp-design-frames", "--socket", "browser.sock"]
        );
        assert_eq!(
            frames.env,
            [
                (BROWSER_CHAT_ENV.into(), chat.into()),
                (DESIGN_FRAMES_TOKEN_ENV.into(), "scoped-test-secret".into())
            ]
        );
        assert!(!format!("{frames:?}").contains("scoped-test-secret"));
        assert!(design_frames_mcp(&browser).is_none());
    }

    #[test]
    fn plan_allows_only_scoped_frame_reads() {
        assert!(plan_mode_allows("mcp__keel_design_frames__frame_list"));
        assert!(plan_mode_allows("keel-design-frames__frame_inspect"));
        assert!(plan_mode_allows("keel-design-frames__frame_preview"));
        for name in [
            "frame_list",
            "other__frame_inspect",
            "frame_preview",
            "other__frame_preview",
            "keel-design-frames__frame_edit",
            "keel-design-frames__frame_create",
            "keel-design-frames__frame_reference",
        ] {
            assert!(!plan_mode_allows(name), "{name}");
        }
    }
}

/// The stdio MCP server for chat cards: `<keel exe> mcp-ui`. No socket and
/// no token. `None` when Keel cannot name its own executable.
pub fn ui_mcp() -> Option<BrowserMcp> {
    let exe = std::env::var_os("KEEL_BROWSER_MCP_EXE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())?;
    Some(BrowserMcp {
        command: exe.to_string_lossy().into_owned(),
        args: vec!["mcp-ui".to_string()],
        env: Vec::new(),
    })
}

/// Writes a file only its owner can read (0600), in a 0700 folder, for
/// configs that carry the browser token. Replaces it atomically.
pub fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(text.as_bytes())?;
    drop(file);
    std::fs::rename(&tmp, path)
}

/// A file-name-safe form of a chat id for per-chat config files.
pub fn chat_file_stem(chat: Option<&str>) -> String {
    let stem: String = chat
        .unwrap_or("")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if stem.is_empty() {
        "shared".to_string()
    } else {
        stem
    }
}

/// A coding-agent CLI. Discovery does not install.
#[async_trait]
pub trait Harness: Send + Sync {
    fn id(&self) -> HarnessId;
    fn display_name(&self) -> &str;
    fn installed(&self) -> bool;
    fn executable(&self) -> Option<PathBuf>;
    fn version(&self) -> &str;

    /// True when the CLI's own terminal frame ends the turn.
    fn deterministic_turn_end(&self) -> bool {
        false
    }

    /// What this CLI's wire lets Keel see and do with the subagents a run
    /// spawns. The default hides them: most drivers have no subagent events
    /// to give, and the engine routes none without `visibility`.
    fn subagent_caps(&self) -> keel_proto::SubagentCaps {
        keel_proto::SubagentCaps::default()
    }

    /// The [`PermissionMode`]s this driver can honour. One entry: no picker.
    fn permission_modes(&self) -> &'static [PermissionMode] {
        &[PermissionMode::Ask]
    }

    async fn models(&self) -> Result<Vec<Model>, HarnessError>;
    async fn reasoning_levels(&self, model: &ModelId) -> Result<Vec<ReasoningLevel>, HarnessError>;

    /// Explicit ACP catalog request in a disposable empty workspace. Never
    /// sends a prompt; a selected model gets its own reasoning choices.
    async fn acp_model_options(
        &self,
        _cwd: &std::path::Path,
        _model: Option<&ModelId>,
    ) -> Result<AcpModelOptions, HarnessError> {
        Err(HarnessError::Failed("This agent does not expose an ACP model picker".into()))
    }


    /// Warm one ACP provider with its base catalog and exact per-model effort
    /// observations, using a disposable empty workspace and no prompt. A
    /// missing model-specific entry means unknown, not that effort is absent.
    async fn acp_warm_model_options(
        &self,
        cwd: &std::path::Path,
        _preferred: &[ModelId],
        publish: &(dyn for<'a> Fn(Option<String>, &'a AcpModelOptions) + Send + Sync),
        _take_priority: &(dyn Fn() -> Option<ModelId> + Send + Sync),
    ) -> Result<Vec<(Option<String>, AcpModelOptions)>, HarnessError> {
        let options = self.acp_model_options(cwd, None).await?;
        publish(None, &options);
        Ok(vec![(None, options)])
    }

    /// All models with their reasoning levels and optional context windows in
    /// one pass. Drivers that resolve models from a catalog should override
    /// this to avoid O(N) reloads.
    async fn models_with_metadata(&self) -> Result<Vec<ModelMetadata>, HarnessError> {
        let models = self.models().await?;
        let mut out = Vec::with_capacity(models.len());
        for model in models {
            let reasoning_levels = self.reasoning_levels(&model.id).await.unwrap_or_default();
            out.push(ModelMetadata {
                model,
                reasoning_levels,
                context_window: None,
            });
        }
        Ok(out)
    }

    /// One line on what this agent is, for Settings.
    fn description(&self) -> &'static str {
        ""
    }

    /// Evict any warm process kept alive for `chat_id`.
    fn evict_chat(&self, _chat_id: &str) {}

    /// Evict all warm processes across all chats.
    fn evict_all(&self) {}

    /// Whether this CLI is signed in, per account or provider. Read-only:
    /// asks the CLI, never reads or stores its credentials. Empty when the
    /// CLI has nothing to check.
    async fn auth_status(&self) -> Vec<AuthAccount> {
        Vec::new()
    }

    /// Sign in to model provider `provider` with its subscription (OAuth),
    /// reporting each step to `on`. Resolves once the credential is stored.
    /// Dropping the future cancels the sign-in.
    async fn sign_in(
        &self,
        _provider: &str,
        _on: &(dyn Fn(SignInEvent) + Send + Sync),
    ) -> Result<(), HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} has no sign-in",
            self.display_name()
        )))
    }

    /// Store or replace an API key for model provider `provider`.
    async fn set_api_key(&self, _provider: &str, _api_key: &str) -> Result<(), HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support API keys",
            self.display_name()
        )))
    }

    /// Remove the stored credential (subscription OAuth token or API key) for `provider`.
    async fn remove_credential(&self, _provider: &str) -> Result<(), HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support disconnecting accounts",
            self.display_name()
        )))
    }

    /// The saved custom endpoints, in the order they were added.
    async fn custom_endpoints(&self) -> Result<Vec<SavedCustomEndpoint>, HarnessError> {
        Ok(Vec::new())
    }

    /// Create (`id` `None`) or update the endpoint `id`, returning it as
    /// saved (with its id). `api_key` `Some` replaces its stored key; `None`
    /// keeps it. Names must be non-empty, unique, and not a built-in
    /// provider's.
    async fn save_custom_endpoint(
        &self,
        _id: Option<&str>,
        _endpoint: &CustomEndpoint,
        _api_key: Option<&str>,
    ) -> Result<CustomEndpoint, HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support custom endpoints",
            self.display_name()
        )))
    }

    /// Delete the endpoint `id` and its stored key.
    async fn remove_custom_endpoint(&self, _id: &str) -> Result<(), HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support custom endpoints",
            self.display_name()
        )))
    }

    /// Ask an OpenAI- or Anthropic-compatible endpoint for its models.
    /// `api_key` `None` falls back to the saved endpoint `endpoint_id`'s key,
    /// only when `base_url` is on the host it was saved with. Never echoes
    /// the key.
    async fn probe_custom_models(
        &self,
        _base_url: &str,
        _api_key: Option<&str>,
        _protocol: CustomProtocol,
        _endpoint_id: Option<&str>,
    ) -> Result<ProbedModels, HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support custom endpoints",
            self.display_name()
        )))
    }

    /// The saved MCP servers, values blanked ([`McpServer::redacted`]).
    async fn mcp_servers(&self) -> Result<Vec<McpServer>, HarnessError> {
        Ok(Vec::new())
    }

    /// Create (`server.id` empty) or update an MCP server, returning it
    /// redacted. A blank env or header value keeps the saved one. Applies to
    /// new runs.
    async fn save_mcp_server(&self, _server: &McpServer) -> Result<McpServer, HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support MCP servers",
            self.display_name()
        )))
    }

    async fn remove_mcp_server(&self, _id: &str) -> Result<(), HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support MCP servers",
            self.display_name()
        )))
    }

    async fn set_mcp_server_enabled(
        &self,
        _id: &str,
        _enabled: bool,
    ) -> Result<McpServer, HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support MCP servers",
            self.display_name()
        )))
    }

    /// Connect to `server`, list its tools and disconnect: the server's own
    /// tool names, or a one-line reason. Blank values come from the saved
    /// server with the same id. Never echoes a value.
    async fn probe_mcp_server(&self, _server: &McpServer) -> Result<Vec<String>, HarnessError> {
        Err(HarnessError::Failed(format!(
            "{} does not support MCP servers",
            self.display_name()
        )))
    }

    /// Arguments for a throwaway, tool-less, session-less prompt whose answer
    /// is printed to stdout. `None`: the CLI has no such mode.
    fn one_shot_args(&self, _model: &ModelId, _prompt: &str) -> Option<Vec<String>> {
        None
    }

    /// Whether [`Self::one_shot`] works for this CLI. Drivers that answer a
    /// one-shot over their own protocol (no print mode) override both.
    fn has_one_shot(&self, model: &ModelId) -> bool {
        self.one_shot_args(model, "").is_some()
    }

    /// Ask once and return what the CLI printed. Runs in the temp dir so no
    /// project instructions load, and never touches a chat's own session.
    async fn one_shot(&self, model: &ModelId, prompt: &str) -> Result<String, HarnessError> {
        let fail = |why: &str| HarnessError::Failed(format!("{}: {why}", self.display_name()));
        let exe = self.executable().ok_or_else(|| fail("not installed"))?;
        let args = self
            .one_shot_args(model, prompt)
            .ok_or_else(|| fail("no one-shot mode"))?;
        let output = capture(&exe, &args, ONE_SHOT_LIMIT)
            .await
            .ok_or_else(|| fail("timed out"))?;
        if !output.status.success() {
            return Err(fail(&format!("exited with {}", output.status)));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Spawn and return a `'static` stream. `controls.inbound` moves into the
    /// task that produces the stream.
    async fn run(
        &self,
        spec: SessionSpec,
        controls: RunControls,
    ) -> Result<
        Pin<Box<dyn Stream<Item = Result<keel_proto::AgentEvent, HarnessError>> + Send>>,
        HarnessError,
    >;
}

#[cfg(test)]
mod image_tests {
    use serde_json::json;

    #[test]
    fn content_images_from_every_dialect() {
        let parts = [
            json!({"type": "text", "text": "Saved to /data/screenshots/a.png. It is shown to the user in the chat."}),
            json!({"type": "image", "data": "iVBOR", "mimeType": "image/png"}),
            json!({"type": "content", "content": {"type": "image", "data": "R0lG", "mimeType": "image/gif"}}),
            json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "/9j/"}}),
            json!({"type": "resource", "resource": {"mimeType": "image/webp", "blob": "UklG"}}),
            json!({"type": "resource", "resource": {"mimeType": "text/plain", "text": "x"}}),
            json!({"type": "text", "text": "Saved to relative.png and Saved to /x/notes.txt"}),
        ];
        assert_eq!(
            super::content_images(&parts),
            [
                "/data/screenshots/a.png",
                "data:image/png;base64,iVBOR",
                "data:image/gif;base64,R0lG",
                "data:image/jpeg;base64,/9j/",
                "data:image/webp;base64,UklG",
            ]
        );
    }
}

#[cfg(test)]
mod tool_detail_tests {
    use serde_json::json;

    #[test]
    fn picks_what_the_call_works_on() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(
            super::tool_detail(&json!({"file_path": format!("{home}/a.rs"), "limit": 5})),
            "~/a.rs"
        );
        // Commands: one line.
        assert_eq!(
            super::tool_detail(&json!({"command": "ls\nrm -rf x"})),
            "ls"
        );
        assert_eq!(
            super::tool_detail(&json!({"url": "https://a.b/c"})),
            "https://a.b/c"
        );
        assert_eq!(super::tool_detail(&json!({"limit": 5})), "");
        assert_eq!(super::tool_detail(&json!(null)), "");
        // Browser tools keep the arguments that name their target; a
        // password field's text never reaches the row.
        assert_eq!(
            super::tool_detail_for(
                "mcp__keel-browser__browser_click",
                &json!({"selector": "#go"})
            ),
            r##"{"selector":"#go"}"##
        );
        assert_eq!(
            super::tool_detail_for(
                "mcp__keel-browser__browser_navigate",
                &json!({"url": "https://a.b/c"})
            ),
            r#"{"url":"https://a.b/c"}"#
        );
        assert_eq!(
            super::tool_detail_for("keel-browser:browser_scroll", &json!({"dy": 600})),
            r#"{"dy":600}"#
        );
        let pw = super::tool_detail_for(
            "mcp__keel_browser__browser_type",
            &json!({"selector": "input[type=password]", "text": "hunter22"}),
        );
        assert!(!pw.contains("hunter"), "{pw}");
        assert_eq!(
            super::tool_detail_for("Read", &json!({"file_path": "/x"})),
            "/x"
        );
        assert_eq!(
            super::tool_detail_for("script", &json!({"code": "tools.read({path:'a'})"})),
            "script"
        );
        assert_eq!(
            super::tool_detail_for("script_tools", &json!({})),
            "script tools"
        );
        assert_eq!(
            super::tool_detail_for("script_tools", &json!({"server": "playwright"})),
            "playwright tools"
        );
        assert_eq!(
            super::tool_detail_for("script_tools", &json!({"name": "read"})),
            "read"
        );
        assert_eq!(
            super::tool_detail_for("script_tools", &json!({"names": ["read", "edit", "read"]})),
            "read, edit"
        );
    }

    #[test]
    fn kind_from_name_follows_the_fallback_table() {
        let kind = super::kind_from_name;
        assert_eq!(kind("bash"), Some("execute"));
        assert_eq!(kind("Bash"), Some("execute"));
        assert_eq!(kind("shell"), Some("execute"));
        assert_eq!(kind("script"), Some("execute"));
        assert_eq!(kind("script_tools"), Some("search"));
        assert_eq!(kind("exec_command"), Some("execute"));
        assert_eq!(kind("read_file"), Some("read"));
        assert_eq!(kind("Read"), Some("read"));
        assert_eq!(kind("view_file"), Some("read"));
        assert_eq!(kind("cat"), Some("read"));
        assert_eq!(kind("grep"), Some("search"));
        assert_eq!(kind("glob"), Some("search"));
        assert_eq!(kind("search_files"), Some("search"));
        assert_eq!(kind("find"), Some("search"));
        assert_eq!(kind("list_dir"), Some("search"));
        assert_eq!(kind("ls"), Some("search"));
        assert_eq!(kind("edit"), Some("edit"));
        assert_eq!(kind("write"), Some("edit"));
        assert_eq!(kind("apply_patch"), Some("edit"));
        assert_eq!(kind("str_replace_editor"), Some("edit"));
        assert_eq!(kind("WebFetch"), Some("fetch"));
        assert_eq!(kind("WebSearch"), Some("fetch"));
        assert_eq!(kind("fetch_content"), Some("fetch"));
        assert_eq!(kind("TodoWrite"), Some("plan"));
        assert_eq!(kind("EnterPlanMode"), Some("plan"));
        assert_eq!(kind("memory_read"), Some("memory"));
        assert_eq!(kind("memory_write"), Some("memory"));
        assert_eq!(kind("mcp__keel__memory_read"), Some("memory"));
        assert_eq!(kind("mcp__keel-browser__read_file"), Some("read"));
        assert_eq!(kind("unknown_tool"), None);
    }

    #[test]
    fn plan_entries_read_each_harness_shape() {
        let acp = super::plan_entries(&json!({"entries": [
            {"content": "read notes", "status": "pending", "priority": "high"},
            {"content": "list files", "status": "in_progress", "priority": "medium"}
        ]}));
        assert_eq!(acp[0].content, "read notes");
        assert_eq!(acp[0].priority.as_deref(), Some("high"));
        assert_eq!(acp[1].status, "in_progress");
        let codex = super::plan_entries(&json!([
            {"step": "Run the tests", "status": "inProgress"},
            {"step": "Done", "status": "completed"}
        ]));
        assert_eq!(codex[0].status, "in_progress");
        assert_eq!(codex[0].priority, None);
        assert_eq!(codex[1].status, "completed");
        let todos = super::plan_entries(&json!({"todos": [
            {"content": "Fix the parser", "status": "pending", "priority": "high", "id": "1"}
        ]}));
        assert_eq!(todos.len(), 1);
        assert_eq!(todos[0].content, "Fix the parser");
        assert!(super::plan_entries(&json!({"mode": "plan"})).is_empty());
    }

    #[test]
    fn progress_gate_allows_ten_a_second() {
        let mut gate = super::ProgressGate::default();
        let t0 = std::time::Instant::now();
        assert!(gate.allow_at("t", t0));
        assert!(!gate.allow_at("t", t0 + std::time::Duration::from_millis(50)));
        assert!(gate.allow_at("t", t0 + std::time::Duration::from_millis(100)));
        assert!(gate.allow_at("other", t0));
    }
}

#[cfg(test)]
mod browser_mcp_tests {
    use serde_json::json;

    #[test]
    fn new_tool_details_name_refs_values_and_files() {
        // Compared as values: key order depends on serde_json's features.
        let d = |input: serde_json::Value| {
            serde_json::from_str::<serde_json::Value>(&super::browser_detail(&input)).unwrap()
        };
        assert_eq!(
            d(json!({"ref": "e12", "double": true})),
            json!({"double":true,"ref":"e12"})
        );
        assert_eq!(
            d(json!({"ref": "e4", "values": ["Business", "First"]})),
            json!({"ref":"e4","value":"Business, First"})
        );
        assert_eq!(
            d(json!({"ref": "e9", "paths": ["shots/a.png", "/p/docs/b.pdf"]})),
            json!({"paths":"a.png, b.pdf","ref":"e9"})
        );
        assert_eq!(d(json!({"accept": false})), json!({"accept":false}));
        assert_eq!(
            d(json!({"text": "Saved", "timeout_ms": 5000})),
            json!({"text":"Saved","timeout_ms":5000})
        );
        assert_eq!(d(json!({"level": "error"})), json!({"level":"error"}));
    }

    /// The token reaches only the shim's env; `Debug` (and so logs) never
    /// shows it, and argv never carries it.
    #[test]
    fn the_token_rides_in_env_and_is_redacted() {
        super::set_browser_token(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
        let mcp = super::browser_mcp(
            Some(std::path::Path::new("/tmp/k/browser.sock")),
            Some("chat-1"),
        )
        .unwrap();
        assert!(mcp.env.contains(&(
            super::BROWSER_TOKEN_ENV.to_string(),
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string()
        )));
        assert!(
            mcp.env
                .contains(&(super::BROWSER_CHAT_ENV.to_string(), "chat-1".to_string()))
        );
        assert!(!mcp.args.iter().any(|a| a.contains("0123456789abcdef")));
        let shown = format!("{mcp:?}");
        assert!(
            !shown.contains("0123456789abcdef") && shown.contains("<redacted>"),
            "{shown}"
        );
        assert_eq!(super::chat_file_stem(Some("a/b..c")), "a_b__c");
        assert_eq!(super::chat_file_stem(None), "shared");
    }

    #[test]
    fn private_files_are_owner_only() {
        let dir = std::env::temp_dir().join(format!("keel-private-{}", std::process::id()));
        let path = dir.join("sub").join("x.json");
        super::write_private(&path, "{}").unwrap();
        super::write_private(&path, "{\"a\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\":1}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod plan_mode_tests {

    #[test]
    fn modeling_plan_mode_permissions_are_scoped_to_the_real_server() {
        for name in ["keel-modeling__model_inspect", "mcp__keel_modeling__model_preview"] {
            assert!(super::plan_mode_allows(name), "{name}");
        }
        for name in ["keel-modeling__model_eval", "keel-modeling__model_tx", "keel-modeling__model_export", "other__model_inspect", "model_preview"] {
            assert!(!super::plan_mode_allows(name), "{name}");
        }
    }

    #[test]
    fn plan_research_requires_the_host_or_the_real_namespace() {
        for name in [
            "read", "view_image", "skill", "show_plan", "keel-ui__show_choices",
            "keel-browser__browser_navigate", "mcp__keel_browser__browser_snapshot",
            "keel-browser__browser_screenshot", "keel-browser__browser_console",
            "mcp__keel_design_bank__design_search", "keel-design-bank__design_view",
            "keel-design-bank__design_inspect", "keel-design-frames__frame_preview",
            "keel-modeling__model_inspect", "mcp__keel_modeling__model_preview",
        ] {
            assert!(super::plan_mode_allows(name), "{name}");
        }
        for name in [
            "open_page", "browser_read", "browser_tabs", "browser_list", "browser_get",
            "keel-browser__browser_open_pane", "keel-browser__browser_click",
            "browser_snapshot", "design_search", "frame_inspect",
            "other__show_plan", "other__read", "other__view_image", "other__spawn_subagents",
            "other__browser_snapshot", "other__design_search", "other__keel-browser__browser_snapshot",
            "other:read", "other/read", "keel-browser__design_search",
            "keel-design-bank__design_save", "keel-design-frames__frame_create",
            "keel-modeling__model_eval", "keel-modeling__model_tx", "keel-modeling__model_export",
            "other__model_inspect", "other__model_preview",
        ] {
            assert!(!super::plan_mode_allows(name), "{name}");
        }
    }

    #[test]
    fn plan_console_reads_but_never_clears_logs() {
        let name = "mcp__keel_browser__browser_console";
        assert!(super::plan_mode_allows_call(name, &serde_json::json!({})));
        assert!(super::plan_mode_allows_call(name, &serde_json::json!({"clear": false})));
        assert!(!super::plan_mode_allows_call(name, &serde_json::json!({"clear": true})));
        assert!(!super::plan_mode_allows_call("other__browser_console", &serde_json::json!({})));
    }

    #[test]
    fn native_plan_mode_allows_reads_and_denies_mutations() {
        for read in ["read", "search", "list", "web_fetch", "show_plan"] {
            assert!(super::plan_mode_allows(read), "{read}");
        }
        for write in ["edit", "write", "bash", "browser_click", "memory_write"] {
            assert!(!super::plan_mode_allows(write), "{write}");
        }
    }

    #[test]
    fn plan_mode_guidance_separates_answers_from_proposed_work() {
        let sections: Vec<_> = super::PLAN_MODE_PROMPT.split("\n\n").collect();
        assert!(sections[0].contains("Do not edit files or take state-changing actions"));
        let answer = sections
            .iter()
            .find(|section| section.starts_with("If the user asks for a fact"))
            .unwrap();
        assert!(answer.contains("answer directly in their requested format"));
        assert!(answer.contains("evidence"));
        assert!(answer.contains("could not verify"));
        assert!(answer.contains("Skip the live progress checklist"));
        assert!(answer.contains("even if it takes several reads"));
        assert!(!answer.contains("exactly one plan card"));
        let plan = sections
            .iter()
            .find(|section| section.starts_with("If the user asks for a plan"))
            .unwrap();
        assert!(plan.contains("every verification target the user requested"));
        assert!(plan.contains("protected controls that must stay unchanged"));
        assert!(plan.contains("do not run them or claim they passed"));
        assert!(plan.contains("exactly one plan card"));
        assert!(plan.contains("and stop"));
    }

    #[test]
    fn edit_handoff_avoids_redundant_calls_only_after_required_verification() {
        let guidance = super::UI_CARDS_PROMPT;
        assert!(guidance.contains("run all checks the user requested"));
        assert!(guidance.contains("including any requested readback"));
        assert!(guidance.contains("limits on checks or tests"));
        assert!(guidance.contains("When the tool results you can see already establish"));
        assert!(guidance.contains("protected details the user asked about"));
        assert!(guidance.contains("reread that repeats the same evidence"));
        assert!(guidance.contains("A generic edit success or Files card does not prove"));
        assert!(guidance.contains("missing, stale, partial, or uncertain"));
        assert!(guidance.contains("Report failures and checks that did not run accurately"));
        assert!(guidance.contains("when requested or when a clickable file list or HTML preview"));
    }

    #[test]
    fn exact_file_reads_skip_discovery_without_expanding_scope() {
        let guidance = super::UI_CARDS_PROMPT
            .lines()
            .find(|section| section.starts_with("When a read is needed"))
            .unwrap();
        assert!(guidance.contains("exact, unambiguous workspace path"));
        assert!(guidance.contains("read that file directly using the appropriate permitted tool"));
        assert!(guidance.contains("Do not first list, glob, or search to rediscover it"));
        assert!(guidance.contains("Use narrow discovery if the path is uncertain"));
    }

    #[test]
    fn byte_sensitive_edit_readback_requires_the_actual_edit_receipt() {
        let guidance = super::UI_CARDS_PROMPT
            .split("\n\n")
            .find(|section| section.starts_with("For a deterministic byte-sensitive edit"))
            .unwrap();
        assert!(guidance.contains("already permitted readback"));
        assert!(guidance.contains("one Code Mode script when available"));
        assert!(guidance.contains("separate, sequential `tool(...)` calls"));
        assert!(guidance.contains("not parallel `batch(...)` or one combined shell command"));
        assert!(guidance.contains("only after a definite edit success"));
        assert!(guidance.contains("returned status (`ok`/`is_error`)"));
        assert!(guidance.contains("the actual exit status"));
        assert!(guidance.contains("after failure, denial, a missing result, or an unknown effect"));
        assert!(guidance.contains("Do not automatically retry the edit"));
        assert!(guidance.contains("scope, approvals, and the user's check limits"));
        assert!(guidance.contains("if any condition is not met, do not combine the calls"));
    }

    #[test]
    fn requested_short_checker_gets_a_foreground_receipt() {
        let guidance = super::UI_CARDS_PROMPT
            .split("\n\n")
            .find(|section| section.starts_with("For an explicitly requested short local check"))
            .unwrap();
        assert!(guidance.contains("exact command in foreground `bash`"));
        assert!(guidance.contains("including in Code Mode"));
        assert!(guidance.contains("Do not substitute `jobs`"));
        assert!(guidance.contains("genuinely long tasks or explicit background requests"));
        assert!(guidance.contains("requested run count, approval decisions, and limits"));
        assert!(guidance.contains("actual exit status and output"));
        assert!(guidance.contains("did not run if it never started"));
        assert!(guidance.contains("outcome is unverified if there is no result"));
        assert!(guidance.contains("Do not bypass a denial or repeat a check that may already have run"));
    }

    #[test]
    fn ui_cards_guidance_keeps_progress_for_milestones_not_short_reads() {
        let progress = super::UI_CARDS_PROMPT.split("\n\n").next().unwrap();
        assert!(progress.contains("distinct milestones"));
        assert!(progress.contains("implementing and verifying a change"));
        assert!(progress.contains("Skip the checklist for a brief factual answer"));
        assert!(progress.contains("does not by itself warrant a progress card"));
        assert!(progress.contains("explicitly limits tool use to reads"));
    }
}
