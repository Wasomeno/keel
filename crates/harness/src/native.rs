//! In-process Keel harness driver built directly on `keel-core`, `keel-tools`,
//! `keel-mcp`, `keel-llm-catalog`, and `keel-llm-route`.
//!
//! Runs the native Rust agent
//! loop while preserving the [`Harness`] contract expected by `keel-engine`.

pub mod usage;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use futures::{Stream, stream};
use keel_bot_harness::{BotEvent, BotHarness, BotHarnessConfig, BotProfile, NapEvent, NapMode};
use keel_core::store::{SessionLog, SessionMeta, new_id as new_session_id};
use keel_core::{
    AGENT_TOOL_NAME, Harness as CoreHarness, HookConfig, ProjectInstructions, RunEvent, RunStop,
    SPAWN_TOOL_NAME, Session, SkillCatalog, SubagentCatalog, SubagentConfig, SubagentDefinition,
    SubagentEvent, SubagentSource, SubagentStopper, TimingPhase, TimingProbe, ToolMode,
    WorkspaceIsolation,
    build_openai_codex_route, build_route,
};
use keel_llm_catalog::{AuthSpec, Catalog, CompatOverrides, LoadedCatalog, ModelSpec, Provider};
use keel_llm_route::{
    CacheProbe, Client, CredentialRef, CredentialStore, EnvResolver, GROK_DEFAULT_CLIENT_ID,
    GROK_TOKEN_URL, OAuthError, OAuthProviderConfig, OAuthTokenSet, OPENAI_DEFAULT_CLIENT_ID,
    OPENAI_TOKEN_URL, SecretResolver, StoreResolver, default_http_client, login_device, login_pkce,
};
use keel_llm_types::{
    CachePolicy, LlmError, LlmEvent, Message, Part, ProtocolId, ReasoningEffort, Role, StopReason,
    ToolSpec,
};
use keel_mcp::{McpConfig, ServerConfig};
use keel_proto::{
    AgentEvent, HarnessId, OptionRole, PermissionMode, QuestionKind, QuestionOption, SubagentCaps,
    SubagentRef, SubagentVisibility, TokenUsage, ToolAsk, ToolDiff, TurnStatus, UserInputAnswer,
    UserInputQuestion,
};
use keel_tools::{
    PermissionDecision, PermissionGate, PermissionRequest, Tool, ToolContext, ToolFuture,
    ToolOutcome, ToolRegistry, Workspace, builtin,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::keel::{KEEL_SYSTEM_PROMPT, KeelProfile, PROJECT_AGENT_DIR};
use crate::{
    AuthAccount, BotSessionSpec, ControlMsg, CustomEndpoint, CustomProtocol, Harness, HarnessError,
    McpServer, Model, ModelId, ModelMetadata, NativeSessionId, ProbedModels, ReasoningLevel,
    RunControls, SavedCustomEndpoint, SessionSpec, SignInEvent,
};

/// Concise one-line description injected into tool schemas. The rule and
/// examples live once in `KEEL_SYSTEM_PROMPT`.
pub const LABEL_DESC: &str = "Required short plain-language progress label describing what you are doing (e.g. \"Getting the gitlab issues in this project\", \"Reading auth settings\"), never raw commands or paths, no trailing dots.";

/// The fixed top of the `<keel_memory>` prompt section.
pub const MEMORY_PREAMBLE: &str = include_str!("../../../prompts/memory.md").trim_ascii_end();

pub const MEMORY_UNAVAILABLE: &str = "Memory is unavailable this turn.";

/// Must equal `keel_rpc::PROTO_VERSION` (checked by engine tests).
pub const MEMORY_PROTO: u32 = 1;

/// System prompt for Dr. Keelee, Keel's built-in teammate designer and team advisor.
pub const DR_KEELEE_SYSTEM_PROMPT: &str =
    include_str!("../../../prompts/dr-keelee.md").trim_ascii_end();

const BOT_CONVERSATION_PROMPT: &str =
    include_str!("../../../prompts/bot-conversation.md").trim_ascii_end();
const BOT_DM_ARTIFACT_PROMPT: &str = concat!(
    "Name the primary result in your reply. If the user needs to open a local deliverable in ",
    "this chat, show the existing artifact from this chat's scratch folder: use ",
    "`keel-ui__show_documents` for supported documents, or `keel-ui__show_files` for other ",
    "finished files, including HTML, CSV and archives. Use `keel-ui__show_images` for finished images and SVGs. ",
    "Keep drafts and inspection renders private. Show only the requested final outputs. ",
    "Use `keel-ui__show_model` only for an actual finished 3D scene ",
    "in this chat, with the poster returned by `model_preview`. A screenshot of a tool or ",
    "preview is not the deliverable. Do not claim an artifact is openable if its tool call ",
    "fails. Keep simple answers in prose."
);

// The harness uses an inclusive usize range. Run until completion, cancellation,
// a deadline or a stall unless the user sets KEEL_MAX_TURNS.
const DEFAULT_MAX_TURNS: usize = usize::MAX;
const MEMORY_IPC_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Providers shown in Settings -> Accounts, ordered for display.
const SETTINGS_PROVIDERS: [(&str, &str, &str, &str); 4] = [
    (
        "openai",
        "OpenAI",
        "ChatGPT Plus / Pro subscription, or OPENAI_API_KEY",
        "openai",
    ),
    (
        "xai",
        "xAI",
        "SuperGrok / X Premium OAuth, or XAI_API_KEY",
        "grok",
    ),
    (
        "commandcode",
        "Command Code",
        "Command Code API key (COMMANDCODE_API_KEY)",
        "commandcode",
    ),
    (
        "opencode",
        "OpenCode",
        "OpenCode API key (OPENCODE_API_KEY)",
        "opencode",
    ),
];

/// Default model preference when the session spec omits one.
const DEFAULT_MODEL_CANDIDATES: [(&str, &str); 8] = [
    ("anthropic", "claude-opus-5-5"),
    ("anthropic", "claude-sonnet-5-5"),
    ("openai", "gpt-6.2-astra"),
    ("grok", "grok-4.7"),
    ("commandcode", "claude-opus-5-5"),
    ("opencode", "claude-opus-5-5"),
    ("minimax", "MiniMax-M3.1-Flash"),
    ("neuralwatt", "nw-large"),
];

/// In-process Rust harness implementing [`Harness`] on `keel-core`.
pub struct KeelHarness {
    max_turns: usize,
    active_cancels: Arc<Mutex<HashMap<u64, CancellationToken>>>,
    next_run_id: AtomicU64,
    cache_probes: Mutex<VecDeque<(String, Arc<CacheProbe>)>>,
}

struct ActiveCancelGuard {
    id: u64,
    active: Arc<Mutex<HashMap<u64, CancellationToken>>>,
}

impl Drop for ActiveCancelGuard {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
    }
}

impl KeelHarness {
    /// Keel's in-process harness.
    pub fn keel() -> Self {
        let max_turns = std::env::var("KEEL_MAX_TURNS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(DEFAULT_MAX_TURNS);
        Self {
            max_turns,
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
            next_run_id: AtomicU64::new(1),
            cache_probes: Mutex::new(VecDeque::new()),
        }
    }

    fn cache_probe(&self, chat_id: &str) -> Arc<CacheProbe> {
        const MAX_TRACKED_CHATS: usize = 64;
        let mut probes = self.cache_probes.lock().unwrap_or_else(|e| e.into_inner());
        let probe = if let Some(index) = probes.iter().position(|(id, _)| id == chat_id) {
            probes
                .remove(index)
                .expect("index came from the same queue")
                .1
        } else {
            if probes.len() == MAX_TRACKED_CHATS {
                probes.pop_front();
            }
            Arc::new(CacheProbe::new(|report| {
                let usage = report.usage;
                tracing::debug!(
                    target: "keel_harness::cache",
                    input_tokens = usage.input_tokens,
                    cached_input_tokens = usage.cache_read_tokens,
                    uncached_input_tokens = usage.input_tokens.saturating_sub(usage.cache_read_tokens),
                    output_tokens = usage.output_tokens,
                    main_request = report.main_request,
                    previous_age_ms = ?report.previous_age.map(|age| age.as_millis()),
                    instructions_changed = report.instructions_changed,
                    tools_changed = report.tools_changed,
                    settings_changed = report.settings_changed,
                    previous_input_is_prefix = report.previous_input_is_prefix,
                    "OpenAI Responses cache usage"
                );
            }))
        };
        probes.push_back((chat_id.to_owned(), Arc::clone(&probe)));
        probe
    }
}

#[async_trait]
impl Harness for KeelHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Keel
    }

    fn display_name(&self) -> &str {
        "Keel"
    }

    fn installed(&self) -> bool {
        true
    }

    fn executable(&self) -> Option<PathBuf> {
        std::env::current_exe().ok()
    }

    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    fn deterministic_turn_end(&self) -> bool {
        true
    }

    fn permission_modes(&self) -> &'static [PermissionMode] {
        &PermissionMode::ALL
    }

    fn description(&self) -> &'static str {
        "Keel’s in-process Rust agent."
    }

    fn has_one_shot(&self, _model: &ModelId) -> bool {
        true
    }

    fn subagent_caps(&self) -> SubagentCaps {
        SubagentCaps {
            visibility: SubagentVisibility::Full,
        }
    }

    fn evict_all(&self) {
        let tokens: Vec<CancellationToken> = self
            .active_cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel();
        }
    }

    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        let loaded = load_catalog();
        for warning in &loaded.warnings {
            tracing::warn!(target: "keel_harness::native", warning = %warning, "catalog overlay warning");
        }
        let store = credential_store();
        Ok(list_models_for(&loaded.catalog, store.as_ref()))
    }

    async fn models_with_metadata(&self) -> Result<Vec<ModelMetadata>, HarnessError> {
        let loaded = load_catalog();
        for warning in &loaded.warnings {
            tracing::warn!(target: "keel_harness::native", warning = %warning, "catalog overlay warning");
        }
        let store = credential_store();
        Ok(list_models_metadata_for(&loaded.catalog, store.as_ref()))
    }

    async fn reasoning_levels(&self, model: &ModelId) -> Result<Vec<ReasoningLevel>, HarnessError> {
        let catalog = load_catalog().catalog;
        let store = credential_store();
        let resolver = secret_resolver();
        let (_, spec) = resolve_model(&catalog, resolver.as_ref(), store.as_ref(), &model.0)?;
        Ok(spec
            .effective_reasoning_levels()
            .into_iter()
            .map(|level| ReasoningLevel(level.as_str().to_string()))
            .collect())
    }

    async fn auth_status(&self) -> Vec<AuthAccount> {
        let catalog = load_catalog().catalog;
        let store = credential_store();
        build_auth_rows(&catalog, store.as_ref())
    }

    async fn sign_in(
        &self,
        provider: &str,
        on: &(dyn Fn(SignInEvent) + Send + Sync),
    ) -> Result<(), HarnessError> {
        let normalized = provider.trim().to_ascii_lowercase();
        if normalized.is_empty()
            || !normalized
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(HarnessError::Failed(format!(
                "unknown provider {provider:?}"
            )));
        }
        let store = credential_store().ok_or_else(|| {
            HarnessError::Failed("cannot locate keel credential store".to_string())
        })?;
        if matches!(normalized.as_str(), "xai" | "grok") {
            let mut config = OAuthProviderConfig::grok();
            apply_grok_oauth_env(&mut config)?;
            let http = default_http_client().map_err(failed)?;
            let tokens = match login_pkce(&http, &config, Duration::from_secs(300), |url| {
                on(SignInEvent::Browser {
                    url: url.to_string(),
                });
            })
            .await
            {
                Ok(tokens) => tokens,
                Err(OAuthError::Bind { .. }) if config.device_authorize_url.is_some() => {
                    login_device(&http, &config, |prompt| {
                        on(SignInEvent::DeviceCode {
                            code: prompt.user_code.clone(),
                            url: prompt
                                .verification_uri_complete
                                .clone()
                                .unwrap_or_else(|| prompt.verification_uri.clone()),
                        });
                    })
                    .await
                    .map_err(failed)?
                }
                Err(err) => return Err(failed(err)),
            };
            store.set_oauth("grok", &tokens).map_err(failed)?;
            let _ = set_env_disabled(&store, "grok", false);
            return Ok(());
        }
        if normalized == "openai" {
            let mut config = OAuthProviderConfig::openai();
            apply_openai_oauth_env(&mut config)?;
            let http = default_http_client().map_err(failed)?;
            let tokens = login_pkce(&http, &config, Duration::from_secs(300), |url| {
                on(SignInEvent::Browser {
                    url: url.to_string(),
                });
            })
            .await
            .map_err(failed)?;
            store.set_oauth("openai", &tokens).map_err(failed)?;
            let _ = set_env_disabled(&store, "openai", false);
            return Ok(());
        }

        let catalog = load_catalog().catalog;
        let catalog_id = canonical_provider_id(&normalized);
        let Some(entry) = catalog.provider(catalog_id) else {
            return Err(HarnessError::Failed(format!(
                "unknown provider `{provider}`"
            )));
        };
        let disabled_env = load_disabled_env(Some(&store));
        let env_vars = auth_env_vars(&entry.auth);
        if !disabled_env.contains(catalog_id)
            && let Some(secret) = env_vars
                .iter()
                .find_map(|name| std::env::var(name).ok())
                .filter(|val| !val.trim().is_empty())
        {
            store.set(catalog_id, &secret).map_err(failed)?;
            return Ok(());
        }
        if store.get(catalog_id).ok().flatten().is_some()
            || store.get_oauth(catalog_id).ok().flatten().is_some()
        {
            return Ok(());
        }
        let env_hint = if env_vars.is_empty() {
            format!("store key `{catalog_id}`")
        } else {
            format!("set {}", env_vars.join(" or "))
        };
        Err(HarnessError::Failed(format!(
            "{} uses an API key: {env_hint}, or add `{catalog_id}` in {}",
            entry.name,
            store.path().display()
        )))
    }

    async fn set_api_key(&self, provider: &str, api_key: &str) -> Result<(), HarnessError> {
        let store = credential_store().ok_or_else(|| {
            HarnessError::Failed("cannot locate keel credential store".to_string())
        })?;
        set_api_key_with(&store, provider, api_key)
    }

    async fn remove_credential(&self, provider: &str) -> Result<(), HarnessError> {
        let store = credential_store().ok_or_else(|| {
            HarnessError::Failed("cannot locate keel credential store".to_string())
        })?;
        remove_credential_with(&store, crate::agent_dir(), provider)
    }

    async fn custom_endpoints(&self) -> Result<Vec<SavedCustomEndpoint>, HarnessError> {
        let Some(store) = credential_store() else {
            return Ok(Vec::new());
        };
        Ok(load_custom_endpoints(&store)
            .into_iter()
            .map(|endpoint| SavedCustomEndpoint {
                has_key: stored_key(&store, &endpoint.id).is_some(),
                endpoint,
            })
            .collect())
    }

    async fn save_custom_endpoint(
        &self,
        id: Option<&str>,
        endpoint: &CustomEndpoint,
        api_key: Option<&str>,
    ) -> Result<CustomEndpoint, HarnessError> {
        let store = credential_store().ok_or_else(|| {
            HarnessError::Failed("cannot locate keel credential store".to_string())
        })?;
        let catalog = load_catalog().catalog;
        upsert_custom_endpoint(&store, &catalog, id, endpoint, api_key)
    }

    async fn remove_custom_endpoint(&self, id: &str) -> Result<(), HarnessError> {
        let store = credential_store().ok_or_else(|| {
            HarnessError::Failed("cannot locate keel credential store".to_string())
        })?;
        delete_custom_endpoint(&store, id)
    }

    async fn probe_custom_models(
        &self,
        base_url: &str,
        api_key: Option<&str>,
        protocol: CustomProtocol,
        endpoint_id: Option<&str>,
    ) -> Result<ProbedModels, HarnessError> {
        let base = normalize_custom_base(base_url).map_err(HarnessError::Failed)?;
        let typed = api_key
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_string);
        let key = typed.or_else(|| {
            let store = credential_store()?;
            saved_custom_key_for(&store, endpoint_id?, &base)
        });
        probe_custom_models_with(&base, key.as_deref(), protocol).await
    }

    async fn mcp_servers(&self) -> Result<Vec<McpServer>, HarnessError> {
        let Some(path) = mcp_servers_path() else {
            return Ok(Vec::new());
        };
        Ok(crate::mcp_servers::load(&path)
            .iter()
            .map(McpServer::redacted)
            .collect())
    }

    async fn save_mcp_server(&self, server: &McpServer) -> Result<McpServer, HarnessError> {
        let path = mcp_servers_path().ok_or_else(no_store)?;
        crate::mcp_servers::upsert(&path, server).map_err(HarnessError::Failed)
    }

    async fn remove_mcp_server(&self, id: &str) -> Result<(), HarnessError> {
        let path = mcp_servers_path().ok_or_else(no_store)?;
        crate::mcp_servers::remove(&path, id).map_err(HarnessError::Failed)
    }

    async fn set_mcp_server_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<McpServer, HarnessError> {
        let path = mcp_servers_path().ok_or_else(no_store)?;
        crate::mcp_servers::set_enabled(&path, id, enabled).map_err(HarnessError::Failed)
    }

    async fn probe_mcp_server(&self, server: &McpServer) -> Result<Vec<String>, HarnessError> {
        let path = mcp_servers_path().ok_or_else(no_store)?;
        let home = std::env::var_os("HOME").map(PathBuf::from);
        crate::mcp_servers::probe(&path, server, home.as_deref())
            .await
            .map_err(HarnessError::Failed)
    }

    async fn one_shot(&self, model: &ModelId, prompt: &str) -> Result<String, HarnessError> {
        let catalog = load_catalog().catalog;
        let store = credential_store();
        let resolver = secret_resolver();
        let (provider, model_spec) =
            resolve_model(&catalog, resolver.as_ref(), store.as_ref(), &model.0)?;
        let route =
            build_route_for_store(&provider, &model_spec, store.as_ref()).map_err(failed)?;
        let client = Client::with_resolver(resolver).map_err(failed)?;
        let mut session = Session::new(route, client).with_cache(CachePolicy::None);
        if (provider.id == "grok" || is_custom_provider(&provider.id))
            && model_spec.compat().supports_reasoning
        {
            let effort = if model_spec
                .effective_reasoning_levels()
                .contains(&ReasoningEffort::None)
            {
                ReasoningEffort::None
            } else {
                ReasoningEffort::Low
            };
            session = session.with_reasoning(effort);
        }
        let outcome = tokio::time::timeout(crate::ONE_SHOT_LIMIT, session.step(Some(prompt)))
            .await
            .map_err(|_| HarnessError::Failed("Keel one-shot timed out".to_string()))?
            .map_err(failed)?;
        if let Some(err) = outcome.error {
            return Err(failed(err));
        }
        if !matches!(
            outcome.message.stop,
            Some(StopReason::EndTurn | StopReason::StopSequence)
        ) || outcome.message.has_tool_calls()
        {
            return Err(HarnessError::Failed(
                "The model did not finish the text response.".into(),
            ));
        }
        Ok(outcome.text())
    }

    async fn run(
        &self,
        spec: SessionSpec,
        controls: RunControls,
    ) -> Result<Pin<Box<dyn Stream<Item = Result<AgentEvent, HarnessError>> + Send>>, HarnessError>
    {
        let catalog = Arc::new(load_catalog().catalog);
        let store = credential_store();
        let resolver = secret_resolver();
        let (provider, model_spec) =
            resolve_model(&catalog, resolver.as_ref(), store.as_ref(), &spec.model.0)?;
        let mut route =
            build_route_for_store(&provider, &model_spec, store.as_ref()).map_err(failed)?;
        let control = codex_affinity_control(&spec.cwd);
        let affinity = !control && set_codex_affinity(&mut route, spec.chat_id.as_deref());
        if affinity || control {
            tracing::debug!(target: "keel_harness::cache", session_id_header = affinity,
                "Codex subscription cache affinity");
        }
        let grok_cache_key = set_grok_affinity(&mut route, spec.chat_id.as_deref());
        if grok_cache_key.is_some() {
            tracing::debug!(
                target: "keel_harness::cache",
                grok_conv_id = grok_cache_key.as_deref().unwrap_or(""),
                "Grok x-grok-conv-id cache affinity"
            );
        }
        let session_cache_key = grok_cache_key.or_else(|| {
            custom_cache_key(&provider.id, route.protocol_id(), spec.chat_id.as_deref())
        });
        let mut client = Client::with_resolver(resolver).map_err(failed)?;
        if matches!(
            route.protocol_id(),
            ProtocolId::OpenAiResponses | ProtocolId::OpenAiChat
        ) && tracing::enabled!(target: "keel_harness::cache", tracing::Level::DEBUG)
            && let Some(chat_id) = &spec.chat_id
        {
            client = client.with_cache_probe(self.cache_probe(chat_id));
        }
        let workspace = if spec.allow_external_paths {
            Workspace::open_unscoped(&spec.cwd).map_err(failed)?
        } else {
            Workspace::open(&spec.cwd).map_err(failed)?
        }
        .with_observed_diffs();

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let max_turns = self.max_turns;
        let run_seq = self.next_run_id.fetch_add(1, Ordering::Relaxed);
        let cancel = CancellationToken::new();
        self.active_cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(run_seq, cancel.clone());
        let cancel_guard = ActiveCancelGuard {
            id: run_seq,
            active: Arc::clone(&self.active_cancels),
        };
        tokio::spawn(async move {
            let _cancel_guard = cancel_guard;
            if let Err(err) = run_session(
                spec,
                controls,
                catalog,
                provider,
                model_spec,
                route,
                client,
                session_cache_key,
                workspace,
                max_turns,
                cancel,
                event_tx.clone(),
            )
            .await
            {
                let _ = event_tx.send(Err(err));
            }
        });

        Ok(Box::pin(stream::unfold(event_rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        })))
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    spec: SessionSpec,
    controls: RunControls,
    catalog: Arc<Catalog>,
    provider: Provider,
    model_spec: ModelSpec,
    route: keel_llm_route::Route,
    client: Client,
    grok_cache_key: Option<String>,
    workspace: Workspace,
    max_turns: usize,
    cancel: CancellationToken,
    event_tx: mpsc::UnboundedSender<Result<AgentEvent, HarnessError>>,
) -> Result<(), HarnessError> {
    if cancel.is_cancelled() {
        let _ = event_tx.send(Ok(AgentEvent::Done {
            status: TurnStatus::Interrupted {},
        }));
        return Ok(());
    }
    let data_dir = spec.data_dir.as_deref();
    if let Some(dir) = data_dir {
        crate::builtin_skills::ensure_builtin_skills(dir);
    }

    let mut registry = build_builtin_registry();
    let skills = discover_skills(&spec.cwd, data_dir, spec.scratch);
    skills.register(&mut registry);

    let memory_socket =
        data_dir.filter(|dir| dir.join("ipc.token").is_file() && dir.join("keel.sock").exists());
    if let Some(dir) = memory_socket {
        // Regular coding chats use the user/project markdown memory store; bots
        // use isolated OptMem (`bot_note`/`bot_recall`/`bot_zoom`/`bot_forget`).
        if spec.bot.is_none() {
            registry.register(MemoryReadTool::new(dir.to_path_buf(), spec.cwd.clone()));
            registry.register(MemoryWriteTool::new(dir.to_path_buf(), spec.cwd.clone()));
        }
        if spec.bot_creator {
            registry.register(BotCreateTool::new(dir.to_path_buf()));
            registry.register(BotListTool::new(dir.to_path_buf()));
            registry.register(BotUpdateTool::new(dir.to_path_buf()));
            registry.register(BotDeleteTool::new(dir.to_path_buf()));
        }
    }

    let mut session = Session::new(route, client).with_cache(cache_policy_from_env());
    if let Some(key) = grok_cache_key {
        session = session.with_prompt_cache_key(key);
    }
    if let Some(threshold) = grok_compaction_threshold(&provider.id, model_spec.context_window) {
        session = session.with_compaction_threshold(threshold);
    }
    if let Some(effort) = spec
        .reasoning
        .as_ref()
        .and_then(|r| parse_reasoning(&r.0))
        .filter(|_| model_spec.compat().supports_reasoning)
    {
        session = session.with_reasoning(effort);
    }

    let env_tool_mode = tool_mode_from_env()?;

    let sessions_dir = data_dir
        .map(KeelProfile::sessions_dir)
        .unwrap_or_else(|| std::env::temp_dir().join("keel-sessions"));

    let mut resumed_session = try_resume_session(&sessions_dir, spec.resume.as_ref(), &mut session)?;
    let mcp_registration = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            let _ = event_tx.send(Ok(AgentEvent::Done {
                status: TurnStatus::Interrupted {},
            }));
            return Ok(());
        }
        registration = connect_keel_mcps(&mut registry, &spec) => registration,
    };
    let has_ui_tools = mcp_registration.has_ui;

    let has_stored_system = resumed_session
        .as_ref()
        .is_some_and(|opened| opened.has_stored_system);
    let tool_mode = resolve_tool_mode(env_tool_mode, resumed_session.as_ref());

    if let Some(bot_spec) = spec.bot.clone() {
        // Bot sessions call tools directly, never through `script`.
        let mcp_servers = crate::mcp_servers::servers_prompt(&mcp_registration.servers, false);
        return run_bot_session(
            spec,
            bot_spec,
            controls,
            catalog,
            provider,
            model_spec,
            session,
            registry,
            skills,
            has_ui_tools,
            mcp_servers,
            &sessions_dir,
            resumed_session,
            workspace,
            max_turns,
            cancel,
            event_tx,
        )
        .await;
    }

    let timing = native_timing_probe();
    if let Some(probe) = &timing {
        session = session.with_timing_probe(probe.clone());
    }

    let mut grok_dynamic_context: Option<String> = None;
    if !has_stored_system {
        let initial_memory = match memory_socket {
            Some(dir) => Some(fetch_memory_prompt(dir, &spec.cwd).await),
            None => None,
        };
        let project_instructions = (!spec.scratch && !env_flag("KEEL_NO_INSTRUCTIONS"))
            .then(|| ProjectInstructions::discover(&spec.cwd));
        if let Some(instructions) = &project_instructions {
            for warning in instructions.warnings() {
                tracing::warn!(
                    target: "keel_harness::native",
                    warning = %warning,
                    "project instructions warning"
                );
            }
            if !instructions.is_empty() {
                tracing::info!(
                    target: "keel_harness::native",
                    count = instructions.len(),
                    bytes = instructions.total_bytes(),
                    "loaded project instructions"
                );
            }
        }
        let profile_prompt = Some(KEEL_SYSTEM_PROMPT);
        if provider.id == "grok" || is_custom_provider(&provider.id) {
            // Keep top-level system/instructions strictly static so prefix
            // caches stay hot across chats on xAI, vLLM/SGLang, DeepSeek,
            // OpenRouter, and Anthropic-compatible custom endpoints.
            grok_dynamic_context = configure_fresh_system_prompt_split(
                &mut session,
                profile_prompt,
                has_ui_tools,
                spec.scratch,
                spec.project.as_ref(),
                project_instructions.as_ref(),
                initial_memory.as_deref(),
            );
        } else {
            configure_fresh_system_prompt(
                &mut session,
                profile_prompt,
                has_ui_tools,
                spec.scratch,
                spec.project.as_ref(),
                project_instructions.as_ref(),
                initial_memory.as_deref(),
            );
        }
    }

    let (session_log, resumed_from_log, resumed) = match resumed_session.take() {
        Some(opened) => (opened.log, opened.id, true),
        None => {
            let (log, id) = create_session_log(
                &sessions_dir,
                &provider,
                &model_spec,
                &spec.cwd,
                &session,
                tool_mode,
            )?;
            (log, id, false)
        }
    };
    let log_arc = Arc::new(session_log);
    if let Some(report) = &spec.report_session {
        report(
            resumed_from_log.clone(),
            Some(log_arc.path().to_string_lossy().into_owned()),
        );
    }
    registry.register(LabelledTool(ReadToolOutput(log_arc.path().to_path_buf())));
    session = session
        .with_sink(Arc::clone(&log_arc) as Arc<dyn keel_core::SessionSink>)
        .with_tool_output_previews();
    if let Some(ctx) = grok_dynamic_context {
        session.push_message(Message::user(ctx));
    }

    if resumed {
        if let Some(dir) = memory_socket {
            let current = fetch_memory_prompt(dir, &spec.cwd).await;
            let last_known = last_known_memory(&session);
            if should_emit_memory_update(last_known.as_deref(), current.trim()) {
                session.push_message(Message::user(format!(
                    "<keel_memory_update>\n{}\n</keel_memory_update>",
                    current.trim()
                )));
            }
        }
        if !spec.plan_mode && history_ends_in_plan_mode(&session.history) {
            session.push_message(Message::user(format!(
                "[plan mode]\n{}",
                keel_core::PLAN_MODE_OFF_NOTICE
            )));
        }
    }

    push_mcp_servers(
        &mut session,
        crate::mcp_servers::servers_prompt(
            &mcp_registration.servers,
            tool_mode == ToolMode::CodeV1,
        )
        .as_deref(),
    );
    push_available_bots(&mut session, spec.available_bots.as_deref());
    push_team_dispatch(&mut session, spec.team_dispatch.as_deref());
    push_sidechat_context(&mut session, spec.sidechat_context.as_deref());
    push_chat_context(&mut session, spec.chat_context.as_deref());

    let inline_imgs = crate::inline_images(&spec.attachments, model_spec.compat().supports_images)?;
    if !inline_imgs.is_empty() {
        let mut msg = Message::new(Role::User);
        for (file, data) in inline_imgs {
            msg.parts
                .push(Part::text(format!("Attached image: {}", file.name)));
            msg.parts.push(Part::image(file.mime.clone(), data));
        }
        session.push_message(msg);
    }

    let mut initial_prompt = normalize_skill_invocation(&spec.initial_text);
    if initial_prompt.trim().is_empty() && !spec.attachments.is_empty() {
        initial_prompt = "See the attached image(s).".to_string();
    }

    let steers = Arc::new(Mutex::new(VecDeque::<String>::new()));
    let (gate, perm_rx) = PermissionGate::ask();
    let (user_q_tx, user_q_rx) = mpsc::channel::<UserQuestionRequest>(4);
    registry.register(AskUserQuestionsTool::new(user_q_tx));

    let scratch_cwd = spec.scratch.then(|| spec.cwd.clone());
    let stopper: Arc<Mutex<Option<SubagentStopper>>> = Arc::default();
    let router_task = tokio::spawn(control_router(
        controls.inbound,
        perm_rx,
        user_q_rx,
        cancel.clone(),
        Arc::clone(&steers),
        event_tx.clone(),
        spec.permission,
        spec.plan_mode,
        scratch_cwd,
        Arc::clone(&stopper),
    ));

    let hooks = if env_flag("KEEL_HOOKS") {
        HookConfig::load(&spec.cwd)
    } else {
        HookConfig::empty()
    };

    // Fresh subagents are always on for the main agent; the bot team only
    // joins the catalog when the user asked for it (see `team_bots`).
    let subagent_config = {
        let mut cfg = main_subagent_config(&spec.team_bots)
            .with_model_catalog(Arc::clone(&catalog))
            .with_log_dir(log_arc.subagent_dir())
            .with_allow_worktree(!spec.scratch);
        if let Some(dir) = data_dir {
            cfg = cfg.with_worktree_dir(
                KeelProfile::home(dir)
                    .join("worktrees")
                    .join(&resumed_from_log),
            );
        }
        cfg
    };

    let ui_native_tools: Vec<String> = registry
        .names()
        .into_iter()
        .filter(|name| keel_proto::is_ui_tool(name) || *name == "ask_user_questions")
        .map(str::to_string)
        .collect();

    let mut harness = CoreHarness::new(session, Arc::new(registry), workspace)
        .with_permissions(gate)
        .with_skills(skills)
        .with_hooks(hooks)
        .with_hook_context(resumed_from_log, if resumed { "resume" } else { "startup" })
        .with_session_state(Arc::clone(&log_arc) as Arc<dyn keel_tools::SessionState>)
        .with_max_turns(max_turns)
        .with_cancellation(cancel.clone())
        .with_sandbox(env_flag("KEEL_SANDBOX"))
        .with_tool_mode(tool_mode)
        .with_script_output_events()
        .with_native_tools(ui_native_tools)
        .with_bounded_list_read();
    harness = harness.with_subagents(subagent_config);
    *stopper.lock().unwrap_or_else(|p| p.into_inner()) = harness.subagent_stopper();
    if let Some(plan_prompt) =
        keel_plan_mode_prompt(has_ui_tools, keel_tools::plan_sandbox_supported())
    {
        harness = harness.with_plan_mode_prompt(plan_prompt);
    }
    harness = harness.with_plan_mode(spec.plan_mode);

    let full_model_id = format!("{}/{}", provider.id, model_spec.id);
    let context_window = model_spec.context_window;

    let mut next_prompt = Some(initial_prompt);
    let mut final_status: Option<TurnStatus> = None;
    let mut tool_results = ToolResultCounts::default();

    while let Some(prompt) = next_prompt.take() {
        let mut translator = EventTranslator::new(
            event_tx.clone(),
            full_model_id.clone(),
            context_window,
        )
        .with_protocol(model_spec.protocol);
        let outcome = harness
            .run(&prompt, |event| translator.on_event(event))
            .await;
        translator.clear_model_retry();
        tool_results.add(translator.tool_results);
        match outcome {
            Ok(outcome) => match outcome.stop {
                RunStop::EndTurn => {
                    let queued = steers.lock().unwrap_or_else(|p| p.into_inner()).pop_front();
                    if let Some(steer_text) = queued {
                        next_prompt = Some(normalize_skill_invocation(&steer_text));
                    } else {
                        final_status = Some(TurnStatus::Completed {});
                    }
                }
                stop => {
                    let model_error = outcome.last.as_ref().and_then(|m| m.error.clone());
                    final_status = Some(native_terminal_status(
                        stop,
                        outcome.stop_detail,
                        model_error,
                    ));
                }
            },
            Err(err) => {
                final_status = Some(TurnStatus::Errored {
                    message: err.to_string(),
                });
            }
        }
    }

    router_task.abort();
    if let Some(status) = final_status {
        if let Some(event) = tool_results.summary() {
            let _ = event_tx.send(Ok(event));
        }
        if event_tx.send(Ok(AgentEvent::Done { status })).is_ok()
            && let Some(probe) = &timing
        {
            probe.record(TimingPhase::NativeTerminalQueued);
        }
    }
    Ok(())
}

/// Enabled with `KEEL_LOG=info,keel_harness::timing=debug`. This is an
/// ordinary local trace, not a chat event, and includes no chat/request data.
fn native_timing_probe() -> Option<TimingProbe> {
    if !tracing::enabled!(target: "keel_harness::timing", tracing::Level::DEBUG) {
        return None;
    }
    static NEXT_TURN: AtomicU64 = AtomicU64::new(1);
    let turn = NEXT_TURN.fetch_add(1, Ordering::Relaxed);
    let probe = TimingProbe::new(move |sample| {
        tracing::debug!(
            target: "keel_harness::timing",
            turn,
            request = sample.request,
            phase = ?sample.phase,
            elapsed_us = u64::try_from(sample.elapsed.as_micros()).unwrap_or(u64::MAX),
            "model timing",
        );
    });
    probe.record(TimingPhase::NativeProbeStarted);
    Some(probe)
}

fn refresh_teammate_profile(session: &mut Session, config: &BotHarnessConfig) {
    // A log header is a snapshot. Keep transcript and working memory, then
    // let prepare_wake inject the latest notes into the rebuilt system.
    session.system = Some(keel_bot_harness::build_bot_base_system_prompt(
        &config.profile,
        config.include_working_rules,
        None,
    ));
}

#[allow(clippy::too_many_arguments)]
async fn run_bot_session(
    spec: SessionSpec,
    bot_spec: BotSessionSpec,
    controls: RunControls,
    catalog: Arc<Catalog>,
    provider: Provider,
    model_spec: ModelSpec,
    session: Session,
    registry: ToolRegistry,
    skills: SkillCatalog,
    has_ui_tools: bool,
    mcp_servers: Option<String>,
    sessions_dir: &Path,
    mut resumed_session: Option<ResumedSession>,
    workspace: Workspace,
    max_turns: usize,
    cancel: CancellationToken,
    event_tx: mpsc::UnboundedSender<Result<AgentEvent, HarnessError>>,
) -> Result<(), HarnessError> {
    let data_dir = spec.data_dir.as_deref();
    let resumed = resumed_session.is_some();
    let session_id = resumed_session
        .as_ref()
        .map(|opened| opened.id.clone())
        .unwrap_or_else(new_session_id);

    let mut prompt_text = if spec.bot_creator {
        let mut p = DR_KEELEE_SYSTEM_PROMPT.to_string();
        let extra = bot_spec.system_prompt.trim();
        if !extra.is_empty() {
            p.push_str("\n\n");
            p.push_str(extra);
        }
        p
    } else {
        bot_spec.system_prompt
    };
    // Rebuild this portion on resume too. Project rules may have changed.
    if !spec.scratch && !env_flag("KEEL_NO_INSTRUCTIONS")
        && let Some(rules) = ProjectInstructions::discover(&spec.cwd).render()
    {
        prompt_text.push_str("\n\n");
        prompt_text.push_str(&rules);
    }
    if !spec.bot_creator {
        if !prompt_text.trim().is_empty() {
            prompt_text.push_str("\n\n");
        }
        prompt_text.push_str(BOT_CONVERSATION_PROMPT);
    }
    if has_ui_tools {
        prompt_text.push_str("\n\n");
        prompt_text.push_str(crate::UI_CARDS_PROMPT);
    }
    if let Some(artifact_prompt) =
        bot_dm_artifact_prompt(spec.scratch, spec.direct_teammate, has_ui_tools)
    {
        prompt_text.push_str("\n\n");
        prompt_text.push_str(artifact_prompt);
    }
    if let Some(extra_prompt) = bot_workspace_prompt(spec.scratch, spec.allow_external_paths) {
        prompt_text.push_str("\n\n");
        prompt_text.push_str(extra_prompt);
    }
    if let Some(project) = spec.project.as_ref().filter(|p| !p.roots.is_empty()) {
        let mut roots = project.roots.clone();
        if roots.len() > 1 {
            roots[1..].sort_by(|a, b| a.0.cmp(&b.0));
        }
        let text = keel_proto::projects::roots_prompt(&project.name, &roots);
        prompt_text.push_str("\n\n");
        prompt_text.push_str(text.trim_end());
    }

    let profile = BotProfile::new(bot_spec.id, bot_spec.name, bot_spec.memory_dir)
        .with_tagline(bot_spec.tagline)
        .with_system_prompt(prompt_text)
        .with_anti_jobs(bot_spec.anti_jobs);

    let steers = Arc::new(Mutex::new(VecDeque::<String>::new()));
    let (gate, perm_rx) = PermissionGate::ask();
    let user_q_rx = mpsc::channel::<UserQuestionRequest>(4).1;

    let scratch_cwd = spec.scratch.then(|| spec.cwd.clone());
    let stopper: Arc<Mutex<Option<SubagentStopper>>> = Arc::default();
    let router_task = tokio::spawn(control_router(
        controls.inbound,
        perm_rx,
        user_q_rx,
        cancel.clone(),
        Arc::clone(&steers),
        event_tx.clone(),
        spec.permission,
        spec.plan_mode,
        scratch_cwd,
        Arc::clone(&stopper),
    ));

    let hooks = if env_flag("KEEL_HOOKS") {
        HookConfig::load(&spec.cwd)
    } else {
        HookConfig::empty()
    };
    // One level of short-lived helpers. BotHarness strips the private memory
    // tools from their registry. Keep creation and plan-only turns scoped.
    let subagent_config = (!spec.bot_creator && !spec.plan_mode).then(|| {
        let mut cfg = main_subagent_config(&[])
            .with_model_catalog(Arc::clone(&catalog))
            .with_log_dir(sessions_dir.join(format!("{session_id}.subagents")))
            .with_allow_worktree(!spec.scratch);
        if let Some(dir) = data_dir {
            cfg = cfg.with_worktree_dir(KeelProfile::home(dir).join("worktrees").join(&session_id));
        }
        cfg
    });

    let mut cfg = BotHarnessConfig::new(profile);
    cfg.nap_mode = NapMode::Background;
    cfg.include_working_rules = true;
    cfg.include_workspace_instructions = false;
    cfg.extra_tools = registry;
    cfg.permissions = gate;
    cfg.max_turns = max_turns;
    cfg.cancel = cancel.clone();
    cfg.hooks = hooks;
    cfg.sandbox = !spec.allow_external_paths && env_flag("KEEL_SANDBOX");
    cfg.skills = skills;
    cfg.subagents = subagent_config;

    let mut session = session;
    if resumed {
        refresh_teammate_profile(&mut session, &cfg);
    }
    let mut bot_harness = BotHarness::new(session, workspace, cfg).map_err(failed)?;
    bot_harness.inner_mut().set_plan_mode(spec.plan_mode);
    *stopper.lock().unwrap_or_else(|p| p.into_inner()) = bot_harness.inner().subagent_stopper();
    if let Err(err) = bot_harness.prepare_wake().await {
        bot_harness.session_mut().push_message(Message::user(
            "Saved notes could not be loaded. Mention this if relevant and verify any missing details before relying on them."
        ));
        tracing::warn!(
            target: "keel_harness::native",
            error = %err,
            "bot OptMem wake preparation failed"
        );
    }

    let session_log = match resumed_session.take() {
        Some(opened) => opened.log,
        None => create_session_log_with_id(
            sessions_dir,
            &session_id,
            &provider,
            &model_spec,
            &spec.cwd,
            bot_harness.session(),
            ToolMode::Direct,
        )?,
    };
    let log_arc = Arc::new(session_log);
    if let Some(report) = &spec.report_session {
        report(
            session_id.clone(),
            Some(log_arc.path().to_string_lossy().into_owned()),
        );
    }
    bot_harness
        .session_mut()
        .set_sink(Arc::clone(&log_arc) as Arc<dyn keel_core::SessionSink>);
    bot_harness
        .inner_mut()
        .set_session_state(Arc::clone(&log_arc) as Arc<dyn keel_tools::SessionState>);

    if resumed && !spec.plan_mode && history_ends_in_plan_mode(&bot_harness.session().history) {
        bot_harness
            .session_mut()
            .push_message(Message::user(format!(
                "[plan mode]\n{}",
                keel_core::PLAN_MODE_OFF_NOTICE
            )));
    }

    push_mcp_servers(bot_harness.session_mut(), mcp_servers.as_deref());
    push_available_bots(bot_harness.session_mut(), spec.available_bots.as_deref());
    push_team_dispatch(bot_harness.session_mut(), spec.team_dispatch.as_deref());
    push_sidechat_context(bot_harness.session_mut(), spec.sidechat_context.as_deref());
    push_chat_context(bot_harness.session_mut(), spec.chat_context.as_deref());
    if !spec.direct_teammate {
        bot_harness.session_mut().push_message(Message::user(format!(
            "<shared_chat>\nYou are participating in a shared chat. Before replying or using tools, \
             decide whether the latest message actually asks you for something, greets you, or \
             otherwise calls for a contribution from you. A tag can simply refer to you. \
             If the message is for someone else or needs no response from you, output only {} \
             and end the turn without using tools. If you reply, respond as yourself.\n</shared_chat>",
            keel_proto::bots::BOT_NO_REPLY
        )));
    }

    let inline_imgs = crate::inline_images(&spec.attachments, model_spec.compat().supports_images)?;
    if !inline_imgs.is_empty() {
        let mut msg = Message::new(Role::User);
        for (file, data) in inline_imgs {
            msg.parts
                .push(Part::text(format!("Attached image: {}", file.name)));
            msg.parts.push(Part::image(file.mime.clone(), data));
        }
        bot_harness.session_mut().push_message(msg);
    }

    let mut initial_prompt = normalize_skill_invocation(&spec.initial_text);
    if initial_prompt.trim().is_empty() && !spec.attachments.is_empty() {
        initial_prompt = "See the attached image(s).".to_string();
    }

    let full_model_id = format!("{}/{}", provider.id, model_spec.id);
    let context_window = model_spec.context_window;

    let mut next_prompt = Some(initial_prompt);
    let mut final_status: Option<TurnStatus> = None;
    let mut tool_results = ToolResultCounts::default();

    while let Some(prompt) = next_prompt.take() {
        let mut translator = EventTranslator::new(
            event_tx.clone(),
            full_model_id.clone(),
            context_window,
        )
        .with_protocol(model_spec.protocol);
        translator.teammate = true;
        translator.tool_results.verification.teammate = true;
        let outcome = bot_harness
            .run(&prompt, |ev| match ev {
                BotEvent::Harness(run_ev) => translator.on_event(run_ev),
                BotEvent::Nap(NapEvent::Finished { usage, .. }) => {
                    if usage.total() > 0 {
                        let _ = event_tx.send(Ok(AgentEvent::Usage {
                            usage: to_proto_usage(
                                &full_model_id,
                                Some(model_spec.protocol),
                                usage,
                                None,
                            ),
                        }));
                    }
                }
                BotEvent::Nap(NapEvent::Failed { range, error }) => {
                    tracing::warn!(
                        target: "keel_harness::native",
                        block = %range,
                        error = %error,
                        "background optmem nap failed"
                    );
                }
                BotEvent::WakeInjected { .. } | BotEvent::Nap(NapEvent::Started { .. }) => {}
            })
            .await;
        translator.clear_model_retry();
        tool_results.add(translator.tool_results);
        match outcome {
            Ok(outcome) => match outcome.stop() {
                RunStop::EndTurn => {
                    let queued = steers.lock().unwrap_or_else(|p| p.into_inner()).pop_front();
                    if let Some(steer_text) = queued {
                        next_prompt = Some(normalize_skill_invocation(&steer_text));
                    } else {
                        final_status = Some(TurnStatus::Completed {});
                    }
                }
                stop => {
                    let model_error = outcome.run.last.as_ref().and_then(|m| m.error.clone());
                    final_status = Some(native_terminal_status(
                        stop,
                        outcome.run.stop_detail,
                        model_error,
                    ));
                }
            },
            Err(err) => {
                final_status = Some(TurnStatus::Errored {
                    message: err.to_string(),
                });
            }
        }
    }

    router_task.abort();
    if let Some(status) = final_status {
        if let Some(event) = tool_results.summary() {
            let _ = event_tx.send(Ok(event));
        }
        let _ = event_tx.send(Ok(AgentEvent::Done { status }));
    }
    drop(event_tx);
    if !cancel.is_cancelled() {
        tokio::spawn(bot_harness.flush_and_shutdown());
    } else {
        bot_harness.shutdown().await;
    }
    Ok(())
}

struct UserQuestionRequest {
    batch_id: String,
    questions: Vec<UserInputQuestion>,
    responder: oneshot::Sender<Option<Vec<UserInputAnswer>>>,
}

struct PendingUserInput {
    remaining: std::collections::HashSet<String>,
    answers: Vec<UserInputAnswer>,
    responder: oneshot::Sender<Option<Vec<UserInputAnswer>>>,
}

#[allow(clippy::too_many_arguments)]
async fn control_router(
    mut inbound: mpsc::UnboundedReceiver<ControlMsg>,
    mut perm_rx: mpsc::Receiver<PermissionRequest>,
    mut user_q_rx: mpsc::Receiver<UserQuestionRequest>,
    cancel: CancellationToken,
    steers: Arc<Mutex<VecDeque<String>>>,
    event_tx: mpsc::UnboundedSender<Result<AgentEvent, HarnessError>>,
    mut permission: PermissionMode,
    plan_mode: bool,
    scratch_cwd: Option<PathBuf>,
    stopper: Arc<Mutex<Option<SubagentStopper>>>,
) {
    let mut pending_questions: HashMap<String, oneshot::Sender<PermissionDecision>> =
        HashMap::new();
    let mut pending_inputs: Vec<PendingUserInput> = Vec::new();
    let mut next_q_id: u64 = 0;
    let mut inbound_open = true;
    let mut permissions_open = true;
    let mut user_q_open = true;

    while inbound_open || permissions_open || user_q_open {
        let msg = tokio::select! {
            biased;
            msg = inbound.recv(), if inbound_open => ControlSelect::Inbound(msg),
            req = perm_rx.recv(), if permissions_open => ControlSelect::Permission(req),
            req = user_q_rx.recv(), if user_q_open => ControlSelect::UserQuestion(req),
        };

        match msg {
            ControlSelect::Inbound(Some(ControlMsg::Interrupt)) => {
                cancel.cancel();
                for (_, tx) in pending_questions.drain() {
                    let _ = tx.send(PermissionDecision::deny("cancelled"));
                }
                for pending in pending_inputs.drain(..) {
                    let _ = pending.responder.send(None);
                }
            }
            ControlSelect::Inbound(Some(ControlMsg::Answer { answers })) => {
                for ans in answers {
                    if let Some(tx) = pending_questions.remove(&ans.question_id) {
                        let allow = matches!(
                            ans.value.as_str(),
                            "yes" | "true" | "confirm" | "allow" | "allow_once" | "allow_always"
                        );
                        let decision = if allow {
                            PermissionDecision::Allow
                        } else {
                            PermissionDecision::deny("not approved")
                        };
                        let _ = tx.send(decision);
                    } else if let Some(pos) = pending_inputs
                        .iter()
                        .position(|p| p.remaining.contains(&ans.question_id))
                    {
                        let pending = &mut pending_inputs[pos];
                        pending.remaining.remove(&ans.question_id);
                        pending.answers.push(ans);
                        if pending.remaining.is_empty() {
                            let done = pending_inputs.remove(pos);
                            let _ = done.responder.send(Some(done.answers));
                        }
                    }
                }
            }
            ControlSelect::Inbound(Some(ControlMsg::SetPermission(mode))) => {
                // Prompts already shown keep their own explicit answer.
                permission = mode;
            }
            ControlSelect::Inbound(Some(ControlMsg::StopSubagent { id })) => {
                let stopper = stopper.lock().unwrap_or_else(|p| p.into_inner()).clone();
                if let Some(stopper) = stopper {
                    stopper.stop(&id);
                }
            }
            ControlSelect::Inbound(Some(ControlMsg::Steer { text })) => {
                if !text.trim().is_empty() {
                    steers
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push_back(text);
                }
            }
            ControlSelect::Inbound(None) => {
                inbound_open = false;
            }
            ControlSelect::Permission(Some(req)) => {
                if let Some(decision) =
                    auto_permission(&req, permission, plan_mode, scratch_cwd.as_deref())
                {
                    req.respond(decision);
                } else {
                    next_q_id += 1;
                    let q_id = format!("perm-{next_q_id}");
                    let prompt = match parse_subagent_permission_prefix(&req.summary) {
                        Some((agent_name, _)) => {
                            format!("Allow {}? ({agent_name} subagent)", req.tool)
                        }
                        None if req.tool == keel_tools::bounded_read::NAME => {
                            format!("Allow this scope? {}", req.summary)
                        }
                        None => format!("Allow {}?", req.tool),
                    };
                    let tool_ask = ToolAsk::from_input(&req.tool, None, &req.arguments);
                    let question = UserInputQuestion {
                        id: q_id.clone(),
                        kind: QuestionKind::Confirm,
                        prompt,
                        options: vec![
                            QuestionOption::new("yes", "Allow").with_role(OptionRole::AllowOnce),
                            QuestionOption::new("no", "Deny").with_role(OptionRole::RejectOnce),
                        ],
                        required: true,
                        header: None,
                        context: None,
                        tool: Some(tool_ask),
                        multi: false,
                        other: false,
                    };
                    pending_questions.insert(q_id.clone(), req.responder);
                    let _ = event_tx.send(Ok(AgentEvent::Question {
                        id: q_id,
                        questions: vec![question],
                        subagent: None,
                    }));
                }
            }
            ControlSelect::Permission(None) => {
                permissions_open = false;
            }
            ControlSelect::UserQuestion(Some(req)) => {
                let remaining = req
                    .questions
                    .iter()
                    .map(|q| q.id.clone())
                    .collect();
                pending_inputs.push(PendingUserInput {
                    remaining,
                    answers: Vec::with_capacity(req.questions.len()),
                    responder: req.responder,
                });
                let _ = event_tx.send(Ok(AgentEvent::Question {
                    id: req.batch_id,
                    questions: req.questions,
                    subagent: None,
                }));
            }
            ControlSelect::UserQuestion(None) => {
                user_q_open = false;
            }
        }
    }
}

enum ControlSelect {
    Inbound(Option<ControlMsg>),
    Permission(Option<PermissionRequest>),
    UserQuestion(Option<UserQuestionRequest>),
}

/// Parse the `[agent:<name>#<id>] ` prefix attached by `keel-core` when a
/// subagent requests tool permission through the parent gate.
fn parse_subagent_permission_prefix(summary: &str) -> Option<(&str, &str)> {
    let rest = summary.strip_prefix("[agent:")?;
    let end = rest.find(']')?;
    let inner = &rest[..end];
    let (name, id) = inner.split_once('#')?;
    (!name.is_empty() && !id.is_empty()).then_some((name, id))
}

fn auto_permission(
    req: &PermissionRequest,
    permission: PermissionMode,
    plan_mode: bool,
    scratch_cwd: Option<&Path>,
) -> Option<PermissionDecision> {
    let base = crate::tool_base(&req.tool);
    if plan_mode {
        if crate::is_bare_plan_tool(&req.tool)
            && base == "bash"
            && keel_tools::plan_sandbox_supported()
        {
            return (permission == PermissionMode::FullAccess).then_some(PermissionDecision::Allow);
        }
        let allow = crate::plan_mode_allows_call(&req.tool, &req.arguments);
        return Some(if allow {
            PermissionDecision::Allow
        } else {
            PermissionDecision::deny(format!("{} is off in plan mode", req.tool))
        });
    }
    if permission == PermissionMode::FullAccess {
        return Some(PermissionDecision::Allow);
    }
    if matches!(
        base.as_str(),
        "read"
            | "glob"
            | "search"
            | "view_image"
            | "skill"
            | "memory_read"
            | "memory_write"
            | "bot_note"
            | "bot_recall"
            | "bot_zoom"
            | "bot_forget"
            | "web_search"
            | "web_fetch"
            | "ask_user_questions"
            | AGENT_TOOL_NAME
            | SPAWN_TOOL_NAME
    ) || keel_proto::is_ui_tool(&req.tool)
        || (crate::is_browser_tool(&req.tool)
            && (crate::plan_mode_allows(&req.tool) || base == "browser_open_pane"))
        || (crate::is_design_bank_tool(&req.tool) && crate::plan_mode_allows(&req.tool))
        || crate::is_readonly_design_frames_tool(&req.tool)
        || matches!(crate::plan_mcp_name(&req.tool),
            Some((keel_proto::modeling::MCP_NAME, "model_inspect" | "model_preview")))
    {
        return Some(PermissionDecision::Allow);
    }
    if permission == PermissionMode::AutoEdit
        && matches!(base.as_str(), "write" | "edit" | "apply_patch")
    {
        return Some(PermissionDecision::Allow);
    }
    if let Some(cwd) = scratch_cwd
        && matches!(base.as_str(), "write" | "edit")
        && let Some(raw_path) = req
            .arguments
            .get("path")
            .or_else(|| req.arguments.get("file_path"))
            .and_then(Value::as_str)
        && path_inside_dir(cwd, raw_path)
    {
        return Some(PermissionDecision::Allow);
    }
    None
}

fn path_inside_dir(root: &Path, raw: &str) -> bool {
    let candidate = Path::new(raw);
    let target = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let Ok(canon_root) = fs::canonicalize(root) else {
        return false;
    };
    let mut cur = target.as_path();
    let mut tail = Vec::new();
    let resolved = loop {
        if let Ok(real) = fs::canonicalize(cur) {
            let mut out = real;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            break out;
        }
        let Some(name) = cur.file_name() else {
            return false;
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return false;
        };
        cur = parent;
    };
    resolved == canon_root || resolved.starts_with(&canon_root)
}

/// EndTurn is the only clean terminal. Preserve the partial response and tool
/// receipts, but don't turn provider cuts or harness budgets into completion.
fn native_terminal_status(
    stop: RunStop,
    stop_detail: Option<String>,
    model_error: Option<String>,
) -> TurnStatus {
    match stop {
        RunStop::EndTurn => TurnStatus::Completed {},
        RunStop::Cancelled => TurnStatus::Interrupted {},
        other => TurnStatus::Errored {
            message: stop_detail.or(model_error).unwrap_or_else(|| match other {
                RunStop::MaxTurns => "The turn reached its model-round limit.".into(),
                RunStop::TaskTimeout => "The turn reached its time limit.".into(),
                RunStop::Stalled(_) => {
                    "The turn stopped because it stopped making progress.".into()
                }
                RunStop::PrematureFinish(_) => {
                    "The turn ended before its checks were satisfied.".into()
                }
                _ => "The model did not complete the turn.".into(),
            }),
        },
    }
}

/// Counts terminal tool receipts, not task success or proof of side effects.
#[derive(Default)]
struct ToolResultCounts {
    completed: u32,
    failed: u32,
    unknown: u32,
    verification: crate::verification::Verification,
}

impl ToolResultCounts {
    fn record(&mut self, is_error: bool, effect_unknown: bool) {
        let count = if effect_unknown {
            &mut self.unknown
        } else if is_error {
            &mut self.failed
        } else {
            &mut self.completed
        };
        *count = count.saturating_add(1);
    }

    fn add(&mut self, current: Self) {
        self.completed = self.completed.saturating_add(current.completed);
        self.failed = self.failed.saturating_add(current.failed);
        self.unknown = self.unknown.saturating_add(current.unknown);
        self.verification.add(current.verification);
    }

    fn summary(&self) -> Option<AgentEvent> {
        (self.completed != 0
            || self.failed != 0
            || self.unknown != 0
            || !self.verification.counts.is_empty())
        .then_some(AgentEvent::ToolOutcomeSummary {
            completed: self.completed,
            failed: self.failed,
            unknown: self.unknown,
            verification: self.verification.counts,
        })
    }
}

struct EventTranslator {
    teammate: bool,
    tx: mpsc::UnboundedSender<Result<AgentEvent, HarnessError>>,
    model_id: String,
    protocol: Option<ProtocolId>,
    context_window: u32,
    turn_seq: u64,
    model_retrying: bool,
    turn_usage: Option<keel_llm_types::Usage>,
    labels: LabelStream,
    tool_results: ToolResultCounts,
    pending_agent_calls: HashSet<String>,
    represented_agent_calls: HashSet<String>,
    subagent_turns: HashMap<String, u32>,
}

impl EventTranslator {
    fn new(
        tx: mpsc::UnboundedSender<Result<AgentEvent, HarnessError>>,
        model_id: String,
        context_window: u32,
    ) -> Self {
        Self {
            tx,
            model_id,
            protocol: None,
            context_window,
            teammate: false,
            turn_seq: 0,
            model_retrying: false,
            turn_usage: None,
            labels: LabelStream::default(),
            tool_results: ToolResultCounts::default(),
            pending_agent_calls: HashSet::new(),
            represented_agent_calls: HashSet::new(),
            subagent_turns: HashMap::new(),
        }
    }

    fn with_protocol(mut self, protocol: ProtocolId) -> Self {
        self.protocol = Some(protocol);
        self
    }

    fn emit(&self, event: AgentEvent) {
        let _ = self.tx.send(Ok(event));
    }

    fn current_message_id(&self) -> String {
        format!("keel-msg-{}", self.turn_seq.max(1))
    }

    fn clear_model_retry(&mut self) {
        if std::mem::take(&mut self.model_retrying) {
            self.emit(AgentEvent::ModelRetry { retry: None });
        }
    }

    fn on_event(&mut self, event: RunEvent<'_>) {
        match event {
            RunEvent::Model(llm) => match llm {
                LlmEvent::Start { .. } => {
                    self.clear_model_retry();
                    self.turn_seq += 1;
                    self.turn_usage = None;
                    self.labels = LabelStream::default();
                }
                LlmEvent::TextDelta { index, delta } => {
                    if !delta.is_empty() {
                        self.clear_model_retry();
                        self.emit(AgentEvent::Text {
                            message_id: self.current_message_id(),
                            part_id: format!("text-{index}"),
                            delta: delta.clone(),
                            subagent: None,
                        });
                    }
                }
                LlmEvent::ReasoningDelta { index, delta } => {
                    if !delta.is_empty() {
                        self.clear_model_retry();
                        self.emit(AgentEvent::Reasoning {
                            message_id: self.current_message_id(),
                            part_id: format!("think-{index}"),
                            delta: delta.clone(),
                            subagent: None,
                        });
                    }
                }
                LlmEvent::ToolInputDelta {
                    index,
                    call_id,
                    delta,
                } => {
                    let index = *index as u64;
                    if let Some(ev) = self.labels.on_delta(index, call_id.as_str(), delta) {
                        self.emit(ev);
                    } else if self.teammate && let Some(ev) = self.labels.drafting(index) {
                        self.emit(ev);
                    }
                }
                LlmEvent::Usage(usage) => {
                    self.turn_usage = Some(*usage);
                }
                _ => {}
            },
            RunEvent::TurnFinished { .. } => {
                self.clear_model_retry();
                if let Some(u) = self.turn_usage.take()
                    && u.total() > 0
                {
                    self.emit(AgentEvent::Usage {
                        usage: to_proto_usage(
                            &self.model_id,
                            self.protocol,
                            u,
                            Some(self.context_window),
                        ),
                    });
                }
            }
            RunEvent::Compacted { summary_usage, .. } => {
                if summary_usage.total() > 0 {
                    self.emit(AgentEvent::Usage {
                        usage: to_proto_usage(&self.model_id, self.protocol, summary_usage, None),
                    });
                }
            }
            RunEvent::ToolStarted {
                call_id,
                name,
                summary: _,
                arguments,
            } => {
                // `agent` calls render as dedicated `PartView::Subagent` rows via
                // `SubagentEvent::Started`; suppress the redundant parent tool row.
                if name == AGENT_TOOL_NAME || name == SPAWN_TOOL_NAME {
                    self.pending_agent_calls.insert(call_id.to_owned());
                    return;
                }
                let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
                self.tool_results.verification.started(call_id, name, &args);
                let mut detail = crate::tool_detail_for(name, &args);
                if detail.is_empty() && name == "apply_patch" {
                    detail = patch_first_path(args.get("patch").and_then(Value::as_str));
                }
                let label = crate::tool_label(&args);
                if !label.is_empty()
                    && let Some(ev) = self.labels.emit_if_new(call_id, label.clone())
                {
                    self.emit(ev);
                }
                self.emit(AgentEvent::ToolStarted {
                    tool_id: call_id.to_owned(),
                    name: name.to_owned(),
                    input_bytes: arguments.len() as u64,
                    detail,
                    label,
                    subagent: None,
                    kind: crate::kind_from_name(name).map(str::to_string),
                });
            }
            RunEvent::ToolFinished {
                call_id,
                name,
                is_error,
                effect_unknown,
                summarizes_children,
                observed_file_change,
                preview,
                output,
                images,
                duration_ms,
            } => {
                if !summarizes_children {
                    self.tool_results.record(is_error, effect_unknown);
                    self.tool_results
                        .verification
                        .finished(call_id, name, output, is_error, effect_unknown);
                }
                if self.pending_agent_calls.remove(call_id) {
                    let represented = self.represented_agent_calls.remove(call_id);
                    // Individual start/refusal rows represent the batch. Preserve the raw
                    // error for malformed calls which emitted no per-task receipts.
                    if !is_error || represented {
                        return;
                    }
                    self.emit(AgentEvent::ToolStarted {
                        tool_id: call_id.to_owned(),
                        name: name.to_owned(),
                        input_bytes: 0,
                        detail: String::new(),
                        label: String::new(),
                        subagent: None,
                        kind: crate::kind_from_name(name).map(str::to_string),
                    });
                }
                let diff = observed_file_change
                    .filter(|_| !is_error && !effect_unknown)
                    .map(|change| ToolDiff {
                        path: change.path.clone(),
                        old_text: change.before.clone(),
                        new_text: change.after.clone(),
                    });
                let all_images = if keel_proto::design_frames::is_frame_preview_tool(name)
                    || (self.teammate && keel_proto::is_private_image_inspection(name))
                {
                    // The model still receives ImageAttachment via keel-core.
                    // Do not turn this private inspection into a screenshot file
                    // or a public tool-row thumbnail in the desktop transcript.
                    Vec::new()
                } else {
                    let mut visible: Vec<String> = images
                        .iter()
                        .map(|img| format!("data:{};base64,{}", img.mime, img.data))
                        .collect();
                    visible.extend(crate::saved_paths(output));
                    visible
                };
                let summary_src = if output.is_empty() && !preview.is_empty() {
                    preview
                } else {
                    output
                };
                self.emit(AgentEvent::ToolFinished {
                    tool_id: call_id.to_owned(),
                    summary: summary_line(summary_src, is_error),
                    output_bytes: output.len() as u64,
                    is_error,
                    images: all_images,
                    output_tail: keel_proto::output_tail(output),
                    subagent: None,
                    diff,
                    duration_ms,
                });
            }
            RunEvent::Subagent(ev) => self.on_subagent_event(ev),
            RunEvent::Retrying { attempt, after, .. } => {
                self.model_retrying = true;
                self.emit(AgentEvent::ModelRetry {
                    retry: Some(keel_proto::event::ModelRetry {
                        attempt,
                        delay_ms: u64::try_from(after.as_millis()).unwrap_or(u64::MAX),
                    }),
                });
            }
            RunEvent::Progress { .. } | RunEvent::VerifyRequested { .. } => {}
        }
    }

    fn on_subagent_event(&mut self, event: &SubagentEvent) {
        match event {
            SubagentEvent::Started {
                id,
                parent_call_id,
                agent,
                description,
                depth: _,
                model,
                read_only,
                resumed: _,
                worktree: _,
                worktree_branch,
            } => {
                let tool_id = if let Some(cid) = parent_call_id {
                    self.represented_agent_calls.insert(cid.clone());
                    cid.clone()
                } else {
                    id.clone()
                };
                self.subagent_turns.entry(id.clone()).or_insert(0);
                self.emit(AgentEvent::SubagentStarted {
                    tool_id,
                    subagent_id: id.clone(),
                    name: agent.clone(),
                    description: description.clone(),
                });
                self.emit(AgentEvent::SubagentMeta {
                    subagent_id: id.clone(),
                    model: Some(model.clone()),
                    read_only: Some(*read_only),
                    turns: Some(0),
                    input_tokens: None,
                    output_tokens: None,
                    duration_ms: None,
                    worktree_branch: worktree_branch.clone(),
                    active_tool: Some(String::new()),
                });
            }
            SubagentEvent::Rejected { id, parent_call_id, description, reason } => {
                if let Some(call) = parent_call_id {
                    self.represented_agent_calls.insert(call.clone());
                }
                self.emit(AgentEvent::SubagentRejected {
                    tool_id: parent_call_id.as_ref().unwrap_or(id).clone(),
                    subagent_id: id.clone(),
                    description: description.clone(),
                    reason: reason.clone(),
                });
            }
            SubagentEvent::TextDelta {
                id,
                agent: _,
                index,
                delta,
            } => {
                if !delta.is_empty() {
                    let turn = self.subagent_turns.get(id).copied().unwrap_or(0);
                    self.emit(AgentEvent::Text {
                        message_id: format!("sa-{id}-t{turn}"),
                        part_id: format!("text-{index}"),
                        delta: delta.clone(),
                        subagent: Some(SubagentRef { id: id.clone() }),
                    });
                }
            }
            SubagentEvent::ReasoningDelta {
                id,
                agent: _,
                index,
                delta,
            } => {
                if !delta.is_empty() {
                    let turn = self.subagent_turns.get(id).copied().unwrap_or(0);
                    self.emit(AgentEvent::Reasoning {
                        message_id: format!("sa-{id}-t{turn}"),
                        part_id: format!("think-{index}"),
                        delta: delta.clone(),
                        subagent: Some(SubagentRef { id: id.clone() }),
                    });
                }
            }
            SubagentEvent::ToolStarted {
                id,
                agent: _,
                call_id,
                tool,
                summary,
                arguments,
            } => {
                let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
                let mut detail = crate::tool_detail_for(tool, &args);
                if detail.is_empty() && tool == "apply_patch" {
                    detail = patch_first_path(args.get("patch").and_then(Value::as_str));
                }
                if detail.is_empty() && !summary.is_empty() && summary != tool {
                    detail = summary
                        .strip_prefix(tool.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(summary)
                        .to_string();
                }
                let label = crate::tool_label(&args);
                let kind = crate::kind_from_name(tool).map(str::to_string);
                self.emit(AgentEvent::ToolStarted {
                    tool_id: call_id.clone(),
                    name: tool.clone(),
                    input_bytes: arguments.len() as u64,
                    detail,
                    label,
                    subagent: Some(SubagentRef { id: id.clone() }),
                    kind,
                });
            }
            SubagentEvent::ToolFinished {
                id,
                agent: _,
                call_id,
                tool: _,
                is_error,
                effect_unknown,
                output,
                duration_ms,
            } => {
                let summary = if *effect_unknown {
                    // Preserve uncertainty through the desktop bridge. It is
                    // not evidence that the action failed or was rolled back.
                    self.tool_results.record(*is_error, true);
                    "Outcome unknown. Check for changes before retrying.".to_owned()
                } else {
                    summary_line(output, *is_error)
                };
                self.emit(AgentEvent::ToolFinished {
                    tool_id: call_id.clone(),
                    summary,
                    output_bytes: output.len() as u64,
                    is_error: *is_error || *effect_unknown,
                    images: Vec::new(),
                    output_tail: keel_proto::output_tail(output),
                    subagent: Some(SubagentRef { id: id.clone() }),
                    diff: None,
                    duration_ms: *duration_ms,
                });
            }
            SubagentEvent::TurnFinished {
                id,
                agent: _,
                turn,
                stop: _,
            } => {
                let turns = *turn as u32;
                self.subagent_turns.insert(id.clone(), turns);
                self.emit(AgentEvent::SubagentMeta {
                    subagent_id: id.clone(),
                    model: None,
                    read_only: None,
                    turns: Some(turns),
                    input_tokens: None,
                    output_tokens: None,
                    duration_ms: None,
                    worktree_branch: None,
                    active_tool: None,
                });
            }
            SubagentEvent::Finished {
                id,
                agent: _,
                model,
                stop,
                turns,
                usage,
                duration_ms,
                worktree: _,
                worktree_branch,
            } => {
                self.subagent_turns.remove(id);
                if usage.total() > 0 {
                    // `context_window: None` rolls subagent spend into chat totals
                    // without overwriting the parent's context meter.
                    self.emit(AgentEvent::Usage {
                        usage: to_proto_usage(model, self.protocol, *usage, None),
                    });
                }
                self.emit(AgentEvent::SubagentMeta {
                    subagent_id: id.clone(),
                    model: Some(model.clone()),
                    read_only: None,
                    turns: Some(*turns as u32),
                    input_tokens: Some(usage.input_tokens),
                    output_tokens: Some(usage.output_tokens),
                    duration_ms: Some(*duration_ms),
                    worktree_branch: worktree_branch.clone(),
                    active_tool: Some(String::new()),
                });
                let status = native_terminal_status(*stop, None, None);
                self.emit(AgentEvent::SubagentDone {
                    subagent_id: id.clone(),
                    status,
                });
            }
        }
    }

}

fn patch_first_path(patch: Option<&str>) -> String {
    let Some(patch) = patch else {
        return String::new();
    };
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            let trimmed = rest.split('\t').next().unwrap_or(rest).trim();
            let cleaned = trimmed.strip_prefix("b/").unwrap_or(trimmed);
            if !cleaned.is_empty() && cleaned != "/dev/null" {
                return cleaned.to_string();
            }
        }
    }
    String::new()
}

fn to_proto_usage(
    model_id: &str,
    protocol: Option<ProtocolId>,
    u: keel_llm_types::Usage,
    context_window: Option<u32>,
) -> TokenUsage {
    // OpenAI Chat & Responses (including xAI/Grok) report `input_tokens`
    // inclusive of `cache_read_tokens`; Anthropic reports uncached input only.
    let inclusive_cache = matches!(
        protocol,
        Some(ProtocolId::OpenAiResponses | ProtocolId::OpenAiChat)
    );
    let uncached_input = if inclusive_cache {
        u.input_tokens.saturating_sub(u.cache_read_tokens)
    } else {
        u.input_tokens
    };
    let context_used = context_window.map(|_| {
        uncached_input
            .saturating_add(u.cache_read_tokens)
            .saturating_add(u.cache_write_tokens)
            .saturating_add(u.output_tokens)
    });
    TokenUsage {
        model: model_id.to_string(),
        input: uncached_input,
        output: u.output_tokens,
        cache_read: u.cache_read_tokens,
        cache_write: u.cache_write_tokens,
        cache_warm: 0,
        context_used,
        context_window: context_window.filter(|w| *w > 0).map(u64::from),
    }
}

fn summary_line(output: &str, is_error: bool) -> String {
    let line = output
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(if is_error { "error" } else { "done" });
    if line.chars().count() <= 160 {
        line.to_string()
    } else {
        let head: String = line.chars().take(159).collect();
        format!("{head}…")
    }
}

/// Accumulates streaming tool-call argument JSON so a `label` can fire as
/// soon as its string is complete.
#[derive(Default)]
struct LabelStream {
    by_index: HashMap<u64, (String, String)>,
    emitted: HashSet<String>,
    drafting: HashSet<u64>,
}

impl LabelStream {
    // A large write can stream for minutes before the model supplies the
    // label or starts the tool. Emit only a fixed phrase, never draft text.
    // Keep the actual label eligible to replace this provisional one.
    fn drafting(&mut self, index: u64) -> Option<AgentEvent> {
        let (id, args) = self.by_index.get(&index)?;
        if id.is_empty() || self.emitted.contains(id) || self.drafting.contains(&index) {
            return None;
        }
        let label = if args.contains("<svg") || (args.contains(".svg") &&
            (args.contains("\"patch\"") || args.contains("\"content\"") || args.contains("\"new_string\""))) {
            "Drafting the SVG"
        } else if args.len() < 512 {
            return None;
        } else if args.contains("\"patch\"") || args.contains("\"new_string\"") {
            "Preparing file changes"
        } else if args.contains("\"content\"") && args.contains("\"path\"") {
            "Drafting the file"
        } else if args.contains("\"command\"") {
            "Preparing a command"
        } else {
            return None;
        };
        self.drafting.insert(index);
        Some(AgentEvent::ToolLabel {
            tool_id: id.clone(),
            label: label.into(),
            subagent: None,
        })
    }

    fn on_delta(&mut self, index: u64, call_id: &str, delta: &str) -> Option<AgentEvent> {
        let entry = self
            .by_index
            .entry(index)
            .or_insert_with(|| (call_id.to_string(), String::new()));
        if entry.0.is_empty() && !call_id.is_empty() {
            entry.0 = call_id.to_string();
        }
        entry.1.push_str(delta);
        let label = extract_streaming_label(&entry.1);
        let id = entry.0.clone();
        self.emit_if_new(&id, label)
    }

    fn emit_if_new(&mut self, id: &str, label: String) -> Option<AgentEvent> {
        if id.is_empty() || label.is_empty() || !self.emitted.insert(id.to_string()) {
            return None;
        }
        Some(AgentEvent::ToolLabel {
            tool_id: id.to_string(),
            label,
            subagent: None,
        })
    }
}

fn extract_streaming_label(buf: &str) -> String {
    for key in ["\"label\"", "\"toolAction\""] {
        if let Some(raw) = json_string_after_key(buf, key) {
            let cleaned = crate::sanitize_label(&raw);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    String::new()
}

fn json_string_after_key(buf: &str, key: &str) -> Option<String> {
    let start = buf.find(key)?;
    let after = &buf[start + key.len()..];
    let colon = after.find(':')?;
    let mut rest = after[colon + 1..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    rest = &rest[1..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let next = chars.next()?;
            match next {
                '"' | '\\' | '/' => out.push(next),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if hex.len() < 4 {
                        return None;
                    }
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code)?);
                }
                _ => out.push(next),
            }
            continue;
        }
        if ch == '"' {
            return Some(out);
        }
        out.push(ch);
    }
    None
}

// ---------------------------------------------------------------------------
// Tools, Skills, MCP & Memory Helpers
// ---------------------------------------------------------------------------

fn build_builtin_registry() -> ToolRegistry {
    let mut registry = ToolRegistry::new();
    registry.register(LabelledTool(builtin::read::ReadTool));
    registry.register(LabelledTool(builtin::write::WriteTool));
    registry.register(LabelledTool(builtin::edit::EditTool));
    registry.register(LabelledTool(builtin::apply_patch::ApplyPatchTool));
    registry.register(LabelledTool(builtin::bash::BashTool::new()));
    registry.register(LabelledTool(builtin::glob::GlobTool));
    registry.register(LabelledTool(builtin::search::SearchTool));
    registry.register(LabelledTool(builtin::view_image::ViewImageTool));
    let tavily_resolver: builtin::web_search::KeyResolver =
        Arc::new(|| credential_store().and_then(|store| store.get("tavily").ok().flatten()));
    registry.register(LabelledTool(
        builtin::web_search::WebSearchTool::with_key_resolver(tavily_resolver),
    ));
    registry.register(LabelledTool(builtin::web_fetch::WebFetchTool::new()));
    #[cfg(unix)]
    registry.register(LabelledTool(builtin::jobs::JobsTool::new()));
    registry
}

/// Hand a teammate's card to its own live run before acknowledging delivery.
/// Returning a receipt also keeps the generic output-tail parser from storing it twice.
struct TeammateCard<T>(T, crate::AcpCardReport);

impl<T: Tool> Tool for TeammateCard<T> {
    fn name(&self) -> &str { self.0.name() }
    fn spec(&self) -> ToolSpec { self.0.spec() }
    fn summarize(&self, arguments: &Value) -> String { self.0.summarize(arguments) }
    fn read_only(&self) -> bool { self.0.read_only() }
    fn allowed_in_plan_mode(&self) -> bool { self.0.allowed_in_plan_mode() }
    fn execute<'a>(&'a self, args: Value, context: &'a ToolContext) -> ToolFuture<'a> {
        Box::pin(async move {
            let result = self.0.execute(args, context).await;
            if result.is_error || result.effect_unknown {
                return result;
            }
            let Some(card) = result.text.lines().last()
                .and_then(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|value| value["component"].is_string() && value["component"] != "design_frame")
            else {
                return ToolOutcome::error("Could not read the card. Deliver the result in your reply.");
            };
            match (self.1)(&card) {
                Ok(()) => ToolOutcome::ok("Card saved in this conversation. Do not repeat it."),
                Err(reason) => ToolOutcome::error(format!("Card unavailable. {reason}")),
            }
        })
    }
}

/// Adds a required `label` field to tools and strips it before execution.
struct LabelledTool<T>(T);

impl<T: Tool> Tool for LabelledTool<T> {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn spec(&self) -> ToolSpec {
        let mut spec = self.0.spec();
        if spec.name == "read" {
            spec.description.push_str(
                "\nIf a search gives you the relevant line, use offset and limit to read that section rather than the whole file.",
            );
        }
        if let Some(obj) = spec.input_schema.as_object_mut() {
            let props = obj
                .entry("properties")
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            if let Some(props_obj) = props.as_object_mut() {
                props_obj.insert(
                    "label".to_string(),
                    json!({
                        "type": "string",
                        "description": LABEL_DESC,
                    }),
                );
            }
            let req = obj
                .entry("required")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(req_arr) = req.as_array_mut()
                && !req_arr.iter().any(|v| v.as_str() == Some("label"))
            {
                req_arr.push(Value::String("label".to_string()));
            }
        }
        spec
    }

    fn summarize(&self, arguments: &Value) -> String {
        self.0.summarize(arguments)
    }

    fn parallel_safe(&self) -> bool {
        self.0.parallel_safe()
    }

    fn read_only(&self) -> bool {
        self.0.read_only()
    }

    fn allowed_in_plan_mode(&self) -> bool {
        self.0.allowed_in_plan_mode()
    }

    fn bounded_read_compatible(&self) -> bool {
        self.0.bounded_read_compatible()
    }

    fn timeout(&self, limits: &keel_tools::ToolLimits) -> Option<Duration> {
        self.0.timeout(limits)
    }

    fn effect_arguments(&self, arguments: Value) -> Value {
        self.0.effect_arguments(without_label(arguments))
    }

    fn execute<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> ToolFuture<'a> {
        self.0.execute(without_label(arguments), context)
    }
}

fn without_label(mut arguments: Value) -> Value {
    if let Some(obj) = arguments.as_object_mut() {
        obj.remove("label");
    }
    arguments
}

struct ReadToolOutput(PathBuf);

impl Tool for ReadToolOutput {
    fn name(&self) -> &str {
        "read_tool_output"
    }

    fn spec(&self) -> ToolSpec {
        keel_tools::tool_spec(
            self.name(),
            "Read a recorded tool result from this chat without running the tool again. Supply the call ID from the preview. Use the returned next offset to read another page only if needed.",
            json!({
                "type": "object",
                "properties": {
                    "call_id": {"type": "string"},
                    "offset": {"type": "integer", "minimum": 0, "description": "Byte offset (default 0)."}
                },
                "required": ["call_id"]
            }),
        )
    }

    fn read_only(&self) -> bool {
        true
    }

    fn allowed_in_plan_mode(&self) -> bool {
        true
    }

    fn execute<'a>(&'a self, arguments: Value, _context: &'a ToolContext) -> ToolFuture<'a> {
        Box::pin(async move {
            let Some(id) = arguments
                .get("call_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                return ToolOutcome::error(
                    "Expected a non-empty call_id from a tool result preview.",
                );
            };
            let offset = match arguments.get("offset") {
                None | Some(Value::Null) => 0,
                Some(value) => match value
                    .as_u64()
                    .and_then(|offset| usize::try_from(offset).ok())
                {
                    Some(offset) => offset,
                    None => return ToolOutcome::error("Expected a non-negative byte offset."),
                },
            };
            let path = self.0.clone();
            let id = id.to_owned();
            match tokio::task::spawn_blocking(move || {
                keel_core::store::read_tool_output(&path, &id)
            })
            .await
            {
                Ok(Ok(Some(output))) => tool_output_page(&output, offset),
                Ok(Ok(None)) => {
                    ToolOutcome::error("No recorded result with that call ID in this chat.")
                }
                _ => ToolOutcome::error("Could not read this chat’s recorded tool results."),
            }
        })
    }
}

fn tool_output_page(output: &str, offset: usize) -> ToolOutcome {
    const PAGE_BYTES: usize = 4 * 1024;
    if !output.is_char_boundary(offset) {
        return ToolOutcome::error(
            "Invalid byte offset. Use 0 or the next offset from a previous page.",
        );
    }
    let mut end = offset.saturating_add(PAGE_BYTES).min(output.len());
    while !output.is_char_boundary(end) {
        end -= 1;
    }
    let next = if end < output.len() {
        format!("; next offset: {end}")
    } else {
        "; end of result".into()
    };
    ToolOutcome::ok(format!(
        "[Recorded bytes {offset}..{end} of {}{next}]\n{}",
        output.len(),
        &output[offset..end]
    ))
}

fn discover_skills(cwd: &Path, data_dir: Option<&Path>, scratch: bool) -> SkillCatalog {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
    {
        roots.push(home.join(".agents/skills"));
        roots.push(home.join(".claude/skills"));
    }
    if let Some(agent) = crate::agent_dir() {
        roots.push(agent.join("skills"));
    }
    if let Some(dir) = data_dir {
        roots.push(crate::builtin_skills::builtin_skills_root(dir));
        roots.push(crate::builtin_skills::document_skills_root(dir));
        roots.push(crate::builtin_skills::design_skills_root(dir));
    }
    if !scratch {
        roots.push(cwd.join(PROJECT_AGENT_DIR).join("skills"));
        roots.push(cwd.join(".agents/skills"));
        roots.push(cwd.join(".claude/skills"));
    }
    SkillCatalog::discover_roots(roots.iter().map(PathBuf::as_path))
}

fn normalize_skill_invocation(text: &str) -> String {
    let trimmed = text.trim_start();
    let Some(rest) = trimmed.strip_prefix("/skill:") else {
        return text.to_string();
    };
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let name = &rest[..end];
    if name.is_empty() {
        return text.to_string();
    }
    let tail = rest[end..].trim();
    if tail.is_empty() {
        format!("Invoke the `skill` tool with `skill: \"{name}\"` and follow its instructions.")
    } else {
        format!(
            "Invoke the `skill` tool with `skill: \"{name}\"` and follow its instructions.\n\n{tail}"
        )
    }
}

/// What starting a chat's MCP servers produced: whether the card tools are
/// there, and one note per server that was started (see
/// [`crate::mcp_servers::servers_prompt`]).
#[derive(Default)]
struct McpRegistration {
    has_ui: bool,
    servers: Vec<crate::mcp_servers::McpServerNote>,
}

pub(super) fn builtin_servers(spec: &SessionSpec, include_ui: bool) -> BTreeMap<String, ServerConfig> {
    let mut servers = BTreeMap::new();
    if include_ui && let Some(mut ui) = crate::ui_mcp()
        && is_keel_mcp_exe(&ui.command)
    {
        if spec.direct_teammate {
            ui.env.push(("KEEL_DM_FILES".into(), "1".into()));
        }
        servers.insert(
            crate::UI_MCP_NAME.to_string(),
            ServerConfig {
                command: ui.command,
                args: ui.args,
                enabled: true,
                env: Vec::new(),
                parallel_safe: true,
                startup_timeout_ms: 10_000,
                url: None,
                headers: BTreeMap::new(),
                env_vars: ui.env.into_iter().collect(),
            },
        );
    }
    if let Some(browser) =
        crate::browser_mcp(spec.browser_sock.as_deref(), spec.browser_chat.as_deref())
        && is_keel_mcp_exe(&browser.command)
    {
        let design = crate::design_bank_mcp(&browser);
        let frames = crate::design_frames_mcp(&browser);
        for (id, server) in [
            (crate::BROWSER_MCP_NAME, browser),
            (crate::DESIGN_BANK_MCP_NAME, design),
        ]
        .into_iter()
        .chain(frames.map(|server| (crate::DESIGN_FRAMES_MCP_NAME, server)))
        {
            servers.insert(
                id.to_string(),
                ServerConfig {
                    command: server.command,
                    args: server.args,
                    enabled: true,
                    env: Vec::new(),
                    parallel_safe: false,
                    startup_timeout_ms: 10_000,
                    url: None,
                    headers: BTreeMap::new(),
                    env_vars: server.env.into_iter().collect(),
                },
            );
        }
    }
    #[cfg(target_os = "macos")]
    if let (Some(data_dir), Some(chat)) = (spec.data_dir.as_deref(), spec.chat_id.as_deref())
        && keel_proto::modeling::board_dir(data_dir, chat).is_some()
        && let Some(exe) = std::env::var_os("KEEL_BROWSER_MCP_EXE")
            .map(PathBuf::from)
            .or_else(|| std::env::current_exe().ok())
        && let Some(command) = exe.to_str().filter(|command| is_keel_mcp_exe(command))
    {
        servers.insert(
            keel_proto::modeling::MCP_NAME.to_string(),
            ServerConfig {
                command: command.to_owned(),
                args: vec![
                    "--data-dir".into(), data_dir.to_string_lossy().into_owned(),
                    "mcp-modeling".into(), "--chat".into(), chat.into(),
                    "--workspace".into(), spec.cwd.to_string_lossy().into_owned(),
                ],
                enabled: true,
                env: Vec::new(),
                parallel_safe: false,
                startup_timeout_ms: 10_000,
                url: None,
                headers: BTreeMap::new(),
                env_vars: crate::browser_token()
                    .map(|token| (crate::BROWSER_TOKEN_ENV.to_string(), token))
                    .into_iter()
                    .collect(),
            },
        );
    }
    servers
}

async fn connect_keel_mcps(registry: &mut ToolRegistry, spec: &SessionSpec) -> McpRegistration {
    let servers = builtin_servers(spec, true);
    let path = mcp_servers_path();
    let user = path
        .as_deref()
        .map(crate::mcp_servers::enabled_configs)
        .unwrap_or_default();
    let reporter = spec.bot.as_ref().and(spec.report_acp_card.clone());
    let mut registration = register_mcps(registry, servers, user, &spec.cwd, reporter).await;
    // The names the user gave their servers, for the model's server list.
    let names: BTreeMap<String, String> = path
        .as_deref()
        .map(|path| {
            crate::mcp_servers::load(path)
                .into_iter()
                .map(|server| (server.id, server.name))
                .collect()
        })
        .unwrap_or_default();
    for note in &mut registration.servers {
        if let Some(name) = names.get(&note.id).filter(|_| !note.built_in) {
            *note = crate::mcp_servers::McpServerNote::new(
                &note.id,
                Some(name),
                false,
                note.http,
                note.tools,
            );
        }
    }
    registration
}

/// Starts the built-in servers and the user's at once. Every tool is
/// `server__tool`; a user tool never replaces a name already registered. A
/// server that fails only logs a warning (names, never values) and is noted as
/// failed for the model's server list.
async fn register_mcps(
    registry: &mut ToolRegistry,
    built_in: BTreeMap<String, ServerConfig>,
    user: Vec<(String, ServerConfig)>,
    cwd: &Path,
    reporter: Option<crate::AcpCardReport>,
) -> McpRegistration {
    if built_in.is_empty() && user.is_empty() {
        return McpRegistration::default();
    }
    // Every server started, with how it is reached; tool counts come below.
    let mut notes: Vec<crate::mcp_servers::McpServerNote> = built_in
        .iter()
        .map(|(id, cfg)| (id, cfg, true))
        .chain(user.iter().map(|(id, cfg)| (id, cfg, false)))
        .map(|(id, cfg, is_built_in)| {
            crate::mcp_servers::McpServerNote::new(id, None, is_built_in, cfg.url.is_some(), None)
        })
        .collect();
    let config = McpConfig {
        servers: built_in,
        warnings: Vec::new(),
    };
    let reserved: Vec<String> = registry.names().into_iter().map(str::to_string).collect();
    let (setup, user_setup) = tokio::join!(
        config.connect(&reserved, Some(cwd)),
        crate::mcp_servers::connect_configs(user, &reserved, Some(cwd)),
    );
    for warning in setup.warnings.iter().chain(&user_setup.warnings) {
        tracing::warn!(target: "keel_harness::native", warning = %warning, "MCP setup warning");
    }
    let mut has_ui = false;
    let mut registered: BTreeMap<String, usize> = BTreeMap::new();
    for tool in setup.tools {
        *registered.entry(tool.server().to_string()).or_default() += 1;
        let is_ui = keel_proto::is_ui_tool(tool.name());
        if is_ui {
            has_ui = true;
        }
        let allowed = crate::plan_mode_allows(tool.name());
        let tool = tool.with_allowed_in_plan_mode(allowed);
        if is_ui && let Some(report) = &reporter {
            registry.register(TeammateCard(tool, report.clone()));
        } else if is_ui {
            registry.register(tool);
        } else {
            registry.register(LabelledTool(tool));
        }
    }
    for tool in user_setup.tools {
        if registry.names().contains(&tool.name()) {
            tracing::warn!(target: "keel_harness::native", tool = %tool.name(), "MCP tool skipped: the name is already registered");
            continue;
        }
        *registered.entry(tool.server().to_string()).or_default() += 1;
        // Only setup for a Keel-owned server can receive MCP Plan allowance.
        registry.register(LabelledTool(tool.with_allowed_in_plan_mode(false)));
    }
    let connected: std::collections::BTreeSet<&String> = setup
        .connected
        .iter()
        .chain(&user_setup.connected)
        .collect();
    for note in &mut notes {
        if connected.contains(&note.id) {
            note.tools = Some(registered.get(&note.id).copied().unwrap_or(0));
        }
    }
    McpRegistration {
        has_ui,
        servers: notes,
    }
}

fn is_keel_mcp_exe(cmd: &str) -> bool {
    if std::env::var_os("KEEL_BROWSER_MCP_EXE").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    Path::new(cmd)
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("keel"))
}

// ---------------------------------------------------------------------------
// Memory Tools & Engine Unix Socket Client
// ---------------------------------------------------------------------------

struct AskUserQuestionsTool {
    tx: mpsc::Sender<UserQuestionRequest>,
}

impl AskUserQuestionsTool {
    fn new(tx: mpsc::Sender<UserQuestionRequest>) -> Self {
        Self { tx }
    }
}

impl Tool for AskUserQuestionsTool {
    fn name(&self) -> &str {
        "ask_user_questions"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask_user_questions".to_string(),
            description: "Ask the user 1 to 4 concise clarifying questions in an interactive dock before drafting a plan or acting on high-leverage ambiguity. Pauses this turn until the user answers or skips, then returns their choices inline. Never ask questions whose answers already exist in the codebase. Give each question a short header (1–3 words), a brief context line explaining why it changes the plan, and 2–5 options with tradeoff details. Mark your best default with recommended: true.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": LABEL_DESC},
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string"},
                                "header": {"type": "string", "description": "Short 1–3 word topic tab label (e.g. Storage, Scope, Auth)"},
                                "prompt": {"type": "string", "description": "Clear, direct question"},
                                "context": {"type": "string", "description": "Optional short note on why this changes the plan"},
                                "multi": {"type": "boolean", "description": "Allow selecting multiple options"},
                                "allow_other": {"type": "boolean", "description": "Include an Other… custom text field (default true)"},
                                "required": {"type": "boolean", "description": "Disable skipping (default false)"},
                                "options": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 5,
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "id": {"type": "string"},
                                            "label": {"type": "string"},
                                            "detail": {"type": "string", "description": "One-line tradeoff or consequence"},
                                            "recommended": {"type": "boolean"}
                                        },
                                        "required": ["label"]
                                    }
                                }
                            },
                            "required": ["prompt"]
                        }
                    }
                },
                "required": ["questions"]
            }),
        }
    }

    fn summarize(&self, arguments: &Value) -> String {
        let count = arguments
            .get("questions")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if count == 1 {
            "Asking 1 clarifying question".to_string()
        } else {
            format!("Asking {count} clarifying questions")
        }
    }

    fn parallel_safe(&self) -> bool {
        false
    }

    fn read_only(&self) -> bool {
        true
    }

    fn allowed_in_plan_mode(&self) -> bool {
        true
    }

    fn execute<'a>(&'a self, arguments: Value, _context: &'a ToolContext) -> ToolFuture<'a> {
        let tx = self.tx.clone();
        Box::pin(async move {
            let Some(raw_questions) = arguments.get("questions").and_then(Value::as_array) else {
                return ToolOutcome::error("questions must be an array of 1 to 4 items");
            };
            let batch_id = format!("ask-{}", uuid::Uuid::new_v4().simple());
            let mut questions = Vec::new();
            for (ix, raw) in raw_questions.iter().take(4).enumerate() {
                let Some(prompt) = raw
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let raw_opts = raw
                    .get("options")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let options: Vec<QuestionOption> = raw_opts
                    .iter()
                    .take(5)
                    .enumerate()
                    .filter_map(|(ox, opt)| {
                        let label = opt
                            .get("label")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())?;
                        let id = opt
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("opt_{}", ox + 1));
                        let detail = opt
                            .get("detail")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let recommended = opt
                            .get("recommended")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        Some(
                            QuestionOption::new(id, label)
                                .with_detail(detail)
                                .with_recommended(recommended),
                        )
                    })
                    .collect();
                let kind = if options.is_empty() {
                    QuestionKind::Input
                } else {
                    QuestionKind::Select
                };
                let suffix = raw
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("q{}", ix + 1));
                let mut q = UserInputQuestion::new(
                    format!("{batch_id}:{suffix}"),
                    kind,
                    prompt,
                    options,
                    raw.get("required").and_then(Value::as_bool).unwrap_or(false),
                );
                q.header = raw
                    .get("header")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                q.context = raw
                    .get("context")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                q.multi = raw.get("multi").and_then(Value::as_bool).unwrap_or(false);
                q.other = raw
                    .get("allow_other")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                questions.push(q);
            }
            if questions.is_empty() {
                return ToolOutcome::error("provide at least one question with a non-empty prompt");
            }
            let (resp_tx, resp_rx) = oneshot::channel();
            let req_questions = questions.clone();
            if tx
                .send(UserQuestionRequest {
                    batch_id,
                    questions: req_questions,
                    responder: resp_tx,
                })
                .await
                .is_err()
            {
                return ToolOutcome::error("user input channel closed");
            }
            match resp_rx.await {
                Ok(Some(answers)) => {
                    let mut lines = vec!["User answers:".to_string()];
                    for q in &questions {
                        let label = q.header.as_deref().unwrap_or(&q.prompt);
                        let ans = answers
                            .iter()
                            .find(|a| a.question_id == q.id)
                            .map(|a| a.value.trim())
                            .unwrap_or("");
                        if ans.is_empty() {
                            let rec = q
                                .options
                                .iter()
                                .find(|o| o.recommended)
                                .map(|o| format!(" (recommended default: {})", o.label))
                                .unwrap_or_default();
                            lines.push(format!("- {label}: skipped — proceed with default{rec}"));
                        } else {
                            let resolved: Vec<String> = ans
                                .lines()
                                .map(|part| {
                                    q.options
                                        .iter()
                                        .find(|o| o.id == part)
                                        .map_or_else(|| part.trim().to_string(), |o| o.label.clone())
                                })
                                .filter(|s| !s.is_empty())
                                .collect();
                            lines.push(format!("- {label}: {}", resolved.join(", ")));
                        }
                    }
                    ToolOutcome::ok(lines.join("\n"))
                }
                Ok(None) | Err(_) => {
                    ToolOutcome::error("interrupted while waiting for user answers")
                }
            }
        })
    }
}

struct MemoryReadTool {
    data_dir: PathBuf,
    cwd: PathBuf,
}

impl MemoryReadTool {
    fn new(data_dir: PathBuf, cwd: PathBuf) -> Self {
        Self { data_dir, cwd }
    }
}

impl Tool for MemoryReadTool {
    fn name(&self) -> &str {
        "memory_read"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "memory_read".to_string(),
            description: "Read Keel's notes. Without a slug, returns the whole index and the topic slugs. With a slug, returns that topic's type, description and body.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": LABEL_DESC},
                    "scope": {"type": "string", "enum": ["user", "project"], "description": "user: every project. project: this checkout."},
                    "slug": {"type": "string", "description": "Topic slug. Omit for the index."}
                },
                "required": ["label", "scope"]
            }),
        }
    }

    fn summarize(&self, arguments: &Value) -> String {
        let scope = arguments
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("?");
        match arguments.get("slug").and_then(Value::as_str) {
            Some(slug) if !slug.is_empty() => format!("memory_read {scope}/{slug}"),
            _ => format!("memory_read {scope} index"),
        }
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn read_only(&self) -> bool {
        true
    }

    fn execute<'a>(&'a self, arguments: Value, _context: &'a ToolContext) -> ToolFuture<'a> {
        let data_dir = self.data_dir.clone();
        let cwd = self.cwd.to_string_lossy().into_owned();
        Box::pin(async move {
            let mut params = serde_json::Map::new();
            if let Some(scope) = arguments.get("scope").cloned() {
                params.insert("scope".to_string(), scope);
            }
            if let Some(slug) = arguments.get("slug").cloned() {
                params.insert("slug".to_string(), slug);
            }
            params.insert("cwd".to_string(), json!(cwd));
            match engine_ipc_call(&data_dir, "memory_read", Value::Object(params)).await {
                Ok(result) => {
                    let text = result
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    ToolOutcome::ok(text)
                }
                Err(err) => ToolOutcome::error(format!("Memory error: {err}")),
            }
        })
    }
}

struct MemoryWriteTool {
    data_dir: PathBuf,
    cwd: PathBuf,
}

impl MemoryWriteTool {
    fn new(data_dir: PathBuf, cwd: PathBuf) -> Self {
        Self { data_dir, cwd }
    }
}

impl Tool for MemoryWriteTool {
    fn name(&self) -> &str {
        "memory_write"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "memory_write".to_string(),
            description: "Save or retire one of Keel's notes. upsert writes the topic and its index line; archive retires the topic. type and description are required for upsert.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": LABEL_DESC},
                    "scope": {"type": "string", "enum": ["user", "project"], "description": "user: every project. project: this checkout."},
                    "action": {"type": "string", "enum": ["upsert", "archive"]},
                    "slug": {"type": "string", "description": "Lowercase letters, digits and dashes, up to 64 characters."},
                    "type": {"type": "string", "enum": ["user", "feedback", "project", "reference"]},
                    "description": {"type": "string", "description": "One line, at most 200 characters. Shown in the index."},
                    "body": {"type": "string", "description": "Markdown, at most 32 KiB."}
                },
                "required": ["label", "scope", "action", "slug"]
            }),
        }
    }

    fn summarize(&self, arguments: &Value) -> String {
        let scope = arguments
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let slug = arguments.get("slug").and_then(Value::as_str).unwrap_or("?");
        format!("memory_write {action} {scope}/{slug}")
    }

    fn execute<'a>(&'a self, mut arguments: Value, _context: &'a ToolContext) -> ToolFuture<'a> {
        let data_dir = self.data_dir.clone();
        let cwd = self.cwd.to_string_lossy().into_owned();
        Box::pin(async move {
            if let Some(obj) = arguments.as_object_mut() {
                obj.remove("label");
                obj.insert("cwd".to_string(), json!(cwd));
            }
            match engine_ipc_call(&data_dir, "memory_write", arguments).await {
                Ok(result) => {
                    let text = result
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("Saved.")
                        .to_string();
                    ToolOutcome::ok(text)
                }
                Err(err) => ToolOutcome::error(format!("Memory error: {err}")),
            }
        })
    }
}

/// The creator's private ACP endpoint uses the native schemas and a fixed
/// method allowlist. Never forward unadvertised RPC fields from a vendor.
pub(super) fn team_specs(dir: &Path) -> [(ToolSpec, &'static str); 4] {
    [
        (BotCreateTool::new(dir.into()).spec(), "bots_create"),
        (BotListTool::new(dir.into()).spec(), "bots_list"),
        (BotUpdateTool::new(dir.into()).spec(), "bots_update"),
        (BotDeleteTool::new(dir.into()).spec(), "bots_delete"),
    ]
}

pub(super) async fn team_call(dir: &Path, name: &str, args: &Value) -> Result<Value, String> {
    let (spec, method) = team_specs(dir).into_iter().find(|(s, _)| s.name == name)
        .ok_or("Unknown Team tool")?;
    let mut input = json!({});
    if let Some(fields) = spec.input_schema["properties"].as_object() {
        for key in fields.keys().filter(|k| k.as_str() != "label") {
            if let Some(value) = args.get(key) {
                input[key.as_str()] = value.clone();
            }
        }
    }
    engine_ipc_call(dir, method, input).await
}

struct BotCreateTool {
    data_dir: PathBuf,
}

impl BotCreateTool {
    fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Tool for BotCreateTool {
    fn name(&self) -> &str {
        "create_bot"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "create_bot".to_string(),
            description: "Add a teammate to Keel’s Team with a focused job, voice, system prompt, and anti-jobs. Choose a complete built-in ink portrait for each teammate.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": LABEL_DESC},
                    "name": {"type": "string", "description": "Short, memorable teammate name (e.g. 'Patch', 'Scout', 'Loom')."},
                    "tagline": {"type": "string", "description": "Crisp 3-6 word summary of the teammate's single job and voice."},
                    "system_prompt": {"type": "string", "description": "Full operating instructions: the teammate's one job, voice, workflow, and verification rules."},
                    "anti_jobs": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Explicit hard boundaries the teammate must never cross."
                    },
                    "portrait": {
                        "type": "object",
                        "description": "Supply all nine choices for the ink portrait.",
                        "additionalProperties": false,
                        "properties": {
                            "face": {"type": "string", "enum": ["round", "square", "tapered", "oval"]},
                            "hair": {"type": "string", "enum": ["coils", "sweep", "crop", "bob", "waves", "bun", "pixie"]},
                            "eyes": {"type": "string", "enum": ["focused", "open", "relaxed"]},
                            "glasses": {"type": "string", "enum": ["none", "round", "square"]},
                            "beard": {"type": "string", "enum": ["none", "short", "full"]},
                            "nose": {"type": "string", "enum": ["angle", "soft", "small"]},
                            "mouth": {"type": "string", "enum": ["neutral", "quiet_smile", "warm_smile"]},
                            "collar": {"type": "string", "enum": ["crew", "point", "lapel"]},
                            "tone": {"type": "string", "enum": ["porcelain", "beige", "umber"]}
                        },
                        "required": ["face", "hair", "eyes", "glasses", "beard", "nose", "mouth", "collar", "tone"]
                    }
                },
                "required": ["label", "name", "tagline", "system_prompt", "anti_jobs"]
            }),
        }
    }

    fn summarize(&self, arguments: &Value) -> String {
        arguments
            .get("name")
            .and_then(Value::as_str)
            .map_or_else(
                || "Adding teammate".into(),
                |name| format!("Adding {name} to the team"),
            )
    }

    fn execute<'a>(&'a self, mut arguments: Value, _context: &'a ToolContext) -> ToolFuture<'a> {
        let data_dir = self.data_dir.clone();
        Box::pin(async move {
            if let Some(obj) = arguments.as_object_mut() {
                obj.remove("label");
            }
            match engine_ipc_call(&data_dir, "bots_create", arguments).await {
                Ok(result) => ToolOutcome::ok(
                    serde_json::to_string(&result).unwrap_or_else(|_| "{}".to_string()),
                ),
                Err(err) => ToolOutcome::error(format!("Couldn’t add teammate: {err}")),
            }
        })
    }
}

struct BotListTool {
    data_dir: PathBuf,
}

impl BotListTool {
    fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Tool for BotListTool {
    fn name(&self) -> &str {
        "list_bots"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list_bots".to_string(),
            description: "Inspect the user's Keel Team, including teammates’ taglines, prompts, and anti-jobs.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": LABEL_DESC}
                },
                "required": ["label"]
            }),
        }
    }

    fn summarize(&self, _arguments: &Value) -> String {
        "Checking the team".to_string()
    }

    fn execute<'a>(&'a self, _arguments: Value, _context: &'a ToolContext) -> ToolFuture<'a> {
        let data_dir = self.data_dir.clone();
        Box::pin(async move {
            match engine_ipc_call(&data_dir, "bots_list", json!({})).await {
                Ok(result) => ToolOutcome::ok(
                    serde_json::to_string_pretty(&result).unwrap_or_else(|_| "{}".to_string()),
                ),
                Err(err) => ToolOutcome::error(format!("Couldn’t list teammates: {err}")),
            }
        })
    }
}

struct BotUpdateTool {
    data_dir: PathBuf,
}

impl BotUpdateTool {
    fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Tool for BotUpdateTool {
    fn name(&self) -> &str {
        "update_bot"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "update_bot".to_string(),
            description: "Update a teammate's name, tagline, system_prompt, or anti_jobs."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": LABEL_DESC},
                    "id": {"type": "string", "description": "Target teammate ID from list_bots."},
                    "name": {"type": "string"},
                    "tagline": {"type": "string"},
                    "system_prompt": {"type": "string"},
                    "anti_jobs": {
                        "type": "array",
                        "items": {"type": "string"}
                    }
                },
                "required": ["label", "id"]
            }),
        }
    }

    fn summarize(&self, arguments: &Value) -> String {
        arguments
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| "Updating teammate".into(), |id| format!("Updating {id}"))
    }

    fn execute<'a>(&'a self, mut arguments: Value, _context: &'a ToolContext) -> ToolFuture<'a> {
        let data_dir = self.data_dir.clone();
        Box::pin(async move {
            if let Some(obj) = arguments.as_object_mut() {
                obj.remove("label");
            }
            match engine_ipc_call(&data_dir, "bots_update", arguments).await {
                Ok(result) => ToolOutcome::ok(
                    serde_json::to_string_pretty(&result).unwrap_or_else(|_| "{}".to_string()),
                ),
                Err(err) => ToolOutcome::error(format!("Couldn’t update teammate: {err}")),
            }
        })
    }
}

struct BotDeleteTool {
    data_dir: PathBuf,
}

impl BotDeleteTool {
    fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Tool for BotDeleteTool {
    fn name(&self) -> &str {
        "delete_bot"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "delete_bot".to_string(),
            description: "Remove a teammate by ID. This cannot remove Dr. Keelee.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": LABEL_DESC},
                    "id": {"type": "string", "description": "ID of the teammate to remove."}
                },
                "required": ["label", "id"]
            }),
        }
    }

    fn summarize(&self, arguments: &Value) -> String {
        arguments
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(
                || "Removing teammate".into(),
                |id| format!("Removing {id} from the team"),
            )
    }

    fn execute<'a>(&'a self, mut arguments: Value, _context: &'a ToolContext) -> ToolFuture<'a> {
        let data_dir = self.data_dir.clone();
        Box::pin(async move {
            if let Some(obj) = arguments.as_object_mut() {
                obj.remove("label");
            }
            match engine_ipc_call(&data_dir, "bots_delete", arguments).await {
                Ok(result) => ToolOutcome::ok(
                    serde_json::to_string_pretty(&result).unwrap_or_else(|_| "{}".to_string()),
                ),
                Err(err) => ToolOutcome::error(format!("Couldn’t remove teammate: {err}")),
            }
        })
    }
}

async fn fetch_memory_prompt(data_dir: &Path, cwd: &Path) -> String {
    let fallback = || format!("{MEMORY_PREAMBLE}\n\n{MEMORY_UNAVAILABLE}");
    let params = json!({ "cwd": cwd.to_string_lossy() });
    match engine_ipc_call(data_dir, "memory_prompt", params).await {
        Ok(result) => result
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(fallback),
        Err(_) => fallback(),
    }
}

async fn engine_ipc_call(data_dir: &Path, method: &str, params: Value) -> Result<Value, String> {
    let token = fs::read_to_string(data_dir.join("ipc.token"))
        .map_err(|e| format!("could not read ipc.token: {e}"))?;
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err("ipc.token is empty".to_string());
    }
    let sock_path = data_dir.join("keel.sock");
    tokio::time::timeout(MEMORY_IPC_TIMEOUT, async {
        let mut stream = UnixStream::connect(&sock_path)
            .await
            .map_err(|e| format!("could not connect to engine socket: {e}"))?;
        write_frame(
            &mut stream,
            &json!({"id": "h", "method": "hello", "params": {"token": token, "proto": MEMORY_PROTO}}),
        )
        .await?;
        let hello = read_frame(&mut stream).await?;
        if let Some(err) = hello.get("error") {
            return Err(err["message"]
                .as_str()
                .unwrap_or("Keel refused the connection")
                .to_string());
        }
        write_frame(
            &mut stream,
            &json!({"id": "m", "method": method, "params": params}),
        )
        .await?;
        let reply = read_frame(&mut stream).await?;
        if let Some(err) = reply.get("error") {
            return Err(err["message"]
                .as_str()
                .unwrap_or("Keel refused the call")
                .to_string());
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    })
    .await
    .map_err(|_| "Keel did not answer in time".to_string())?
}

async fn write_frame(stream: &mut UnixStream, value: &Value) -> Result<(), String> {
    let body = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    let len = u32::try_from(body.len()).map_err(|_| "IPC payload too large".to_string())?;
    stream
        .write_all(&len.to_be_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stream.write_all(&body).await.map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())
}

async fn read_frame(stream: &mut UnixStream) -> Result<Value, String> {
    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|e| format!("Keel closed the connection: {e}"))?;
    let len = u32::from_be_bytes(head) as usize;
    if len > MAX_IPC_FRAME_BYTES {
        return Err("Keel sent an oversized reply".to_string());
    }
    let mut buf = vec![0u8; len];
    stream
        .read_exact(&mut buf)
        .await
        .map_err(|e| format!("Keel closed the connection: {e}"))?;
    serde_json::from_slice(&buf).map_err(|_| "Keel sent a bad reply".to_string())
}

// ---------------------------------------------------------------------------
// Session Log, Catalog, Credentials & Model Resolution
// ---------------------------------------------------------------------------

struct ResumedSession {
    log: SessionLog,
    id: String,
    has_stored_system: bool,
    tool_mode: Option<ToolMode>,
}

fn configure_fresh_system_prompt(
    session: &mut Session,
    profile_prompt: Option<&str>,
    has_ui_tools: bool,
    scratch: bool,
    project: Option<&crate::ProjectRoots>,
    project_instructions: Option<&ProjectInstructions>,
    initial_memory: Option<&str>,
) {
    let host_prompt = profile_prompt
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(KEEL_SYSTEM_PROMPT);
    session.system = keel_core::effective_system_prompt(
        Some(host_prompt.trim()),
        Some(keel_core::default_working_rules()),
    );
    if has_ui_tools {
        session.append_system(crate::UI_CARDS_PROMPT);
    }
    if scratch {
        session.append_system(crate::SCRATCH_PROMPT);
    }
    if let Some(project) = project.filter(|p| !p.roots.is_empty()) {
        let mut roots = project.roots.clone();
        if roots.len() > 1 {
            roots[1..].sort_by(|a, b| a.0.cmp(&b.0));
        }
        let text = keel_proto::projects::roots_prompt(&project.name, &roots);
        session.append_system(text.trim_end());
    }
    if let Some(rendered) = project_instructions.and_then(ProjectInstructions::render) {
        session.append_system(&rendered);
    }
    if let Some(mem) = initial_memory {
        session.append_system(&format!(
            "<keel_memory>\n{}\n</keel_memory>",
            mem.trim_end()
        ));
    }
}

/// Configures a fresh session with a strictly static `session.system` (shared
/// across chats for maximum prompt-cache reuse on xAI/Grok) and returns any
/// dynamic per-chat/workspace sections (`SCRATCH_PROMPT`, `<keel_project>`,
/// project instructions, `<keel_memory>`) to be pushed as the first input
/// message instead.
fn configure_fresh_system_prompt_split(
    session: &mut Session,
    profile_prompt: Option<&str>,
    has_ui_tools: bool,
    scratch: bool,
    project: Option<&crate::ProjectRoots>,
    project_instructions: Option<&ProjectInstructions>,
    initial_memory: Option<&str>,
) -> Option<String> {
    let host_prompt = profile_prompt
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(KEEL_SYSTEM_PROMPT);
    session.system = keel_core::effective_system_prompt(
        Some(host_prompt.trim()),
        Some(keel_core::default_working_rules()),
    );
    if has_ui_tools {
        session.append_system(crate::UI_CARDS_PROMPT);
    }

    let mut dynamic: Vec<String> = Vec::new();
    if scratch {
        dynamic.push(crate::SCRATCH_PROMPT.trim().to_owned());
    }
    if let Some(project) = project.filter(|p| !p.roots.is_empty()) {
        let mut roots = project.roots.clone();
        if roots.len() > 1 {
            roots[1..].sort_by(|a, b| a.0.cmp(&b.0));
        }
        let text = keel_proto::projects::roots_prompt(&project.name, &roots);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            dynamic.push(trimmed.to_owned());
        }
    }
    if let Some(rendered) = project_instructions.and_then(ProjectInstructions::render) {
        let trimmed = rendered.trim();
        if !trimmed.is_empty() {
            dynamic.push(trimmed.to_owned());
        }
    }
    if let Some(mem) = initial_memory {
        let trimmed = mem.trim_end();
        if !trimmed.is_empty() {
            dynamic.push(format!("<keel_memory>\n{trimmed}\n</keel_memory>"));
        }
    }
    (!dynamic.is_empty()).then(|| dynamic.join("\n\n"))
}

fn bot_workspace_prompt(scratch: bool, allow_external_paths: bool) -> Option<&'static str> {
    if !scratch {
        return None;
    }
    Some(if allow_external_paths {
        crate::BOT_DM_PROMPT
    } else {
        crate::SCRATCH_PROMPT
    })
}

fn bot_dm_artifact_prompt(
    scratch: bool,
    direct: bool,
    has_ui_tools: bool,
) -> Option<&'static str> {
    (scratch && direct && has_ui_tools).then_some(BOT_DM_ARTIFACT_PROMPT)
}

fn keel_plan_mode_prompt(has_ui_tools: bool, bash_sandboxed: bool) -> Option<String> {
    if !has_ui_tools {
        return None;
    }
    if bash_sandboxed {
        Some(format!(
            "{}\n\nYou may also use `bash` for read-only inspection commands (such as `git status`, `git diff`, `git log`, or `rg`); in plan mode, `bash` runs in a read-only, network-disabled OS sandbox.",
            crate::PLAN_MODE_PROMPT
        ))
    } else {
        Some(crate::PLAN_MODE_PROMPT.to_string())
    }
}

fn extract_tagged_block<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.rfind(&open)? + open.len();
    let tail = &text[start..];
    let end = tail.find(&close)?;
    Some(tail[..end].trim())
}

fn last_known_memory(session: &Session) -> Option<String> {
    for msg in session.history.iter().rev() {
        let text = msg.text();
        if let Some(block) = extract_tagged_block(&text, "keel_memory_update") {
            return Some(block.to_string());
        }
        if let Some(block) = extract_tagged_block(&text, "keel_memory") {
            return Some(block.to_string());
        }
    }
    session
        .system
        .as_deref()
        .and_then(|sys| extract_tagged_block(sys, "keel_memory"))
        .map(str::to_string)
}

fn should_emit_memory_update(last_known: Option<&str>, current: &str) -> bool {
    let current = current.trim();
    if current.is_empty() {
        return false;
    }
    let unavailable = format!("{MEMORY_PREAMBLE}\n\n{MEMORY_UNAVAILABLE}");
    if let Some(prev) = last_known {
        if prev == current {
            return false;
        }
        if current == unavailable && prev != unavailable {
            return false;
        }
    }
    true
}

fn history_ends_in_plan_mode(history: &[Message]) -> bool {
    for msg in history.iter().rev() {
        if msg.role != Role::User {
            continue;
        }
        let text = msg.text();
        if let Some(rest) = text.trim_start().strip_prefix("[plan mode]\n") {
            return rest.trim() != keel_core::PLAN_MODE_OFF_NOTICE;
        }
    }
    false
}

fn try_resume_session(
    sessions_dir: &Path,
    resume: Option<&NativeSessionId>,
    session: &mut Session,
) -> Result<Option<ResumedSession>, HarnessError> {
    let Some(NativeSessionId(raw)) = resume else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let raw_path = Path::new(raw);
    let (dir, id) = if raw_path.is_file() || raw.ends_with(".jsonl") {
        let dir = raw_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(sessions_dir);
        let stem = raw_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(raw.as_str());
        (dir, stem)
    } else {
        (sessions_dir, raw.as_str())
    };
    match SessionLog::open_with_state(dir, id) {
        Ok((log, meta, messages, working_memory)) => {
            session.history = messages;
            if let Some(wm) = working_memory {
                session.restore_working_memory(wm);
            }
            session.restore_script_facts(log.pending_script_facts().clone());
            let has_stored_system = meta.system.is_some();
            if let Some(stored) = meta.system {
                session.system = Some(stored);
            }
            Ok(Some(ResumedSession {
                log,
                id: meta.id,
                has_stored_system,
                tool_mode: meta.tool_mode,
            }))
        }
        Err(err) => {
            tracing::warn!(
                target: "keel_harness::native",
                resume = %raw,
                error = %err,
                "could not resume session log"
            );
            Err(failed(
                "Couldn't resume this session. Its saved history could not be opened. The prompt was not sent to the model.",
            ))
        }
    }
}

/// Most fresh subagents running at once across a run.
pub(crate) const SUBAGENT_MAX_CONCURRENT: usize = keel_core::DEFAULT_MAX_CONCURRENT;
/// Wall clock one subagent gets (always within the run's own deadline).
pub(crate) const SUBAGENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// The main agent's subagents: `spawn_subagents` for fresh, persona-less
/// parallel work, always; subagents can't spawn subagents (depth 1), at most
/// [`SUBAGENT_MAX_CONCURRENT`] run at once, each within [`SUBAGENT_TIMEOUT`].
/// Created bots join as `agent` profiles only when the turn's `team_bots`
/// carries them.
fn main_subagent_config(team_bots: &[crate::TeamBotSpec]) -> SubagentConfig {
    let catalog = build_bot_team_catalog(team_bots).unwrap_or_else(SubagentCatalog::empty);
    SubagentConfig::new(catalog)
        .with_fresh(true)
        .without_round_limit()
        .with_max_depth(1)
        .with_max_concurrent(SUBAGENT_MAX_CONCURRENT)
        .with_timeout(SUBAGENT_TIMEOUT)
}

/// Build the parallel Bot Team subagent catalog from created Keel bots.
/// Replaces the generic built-in profiles (`explore`, `plan`, `worker`, `general`).
/// Returns `None` when there are no team bots, disabling the `agent` tool.
fn build_bot_team_catalog(team_bots: &[crate::TeamBotSpec]) -> Option<SubagentCatalog> {
    if team_bots.is_empty() {
        return None;
    }
    let mut catalog = SubagentCatalog::empty();
    for bot in team_bots {
        let id = bot.id.trim();
        let name = bot.name.trim();
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let tagline = bot.tagline.trim();
        let description = if tagline.is_empty() {
            format!("{name} · Keel teammate")
        } else {
            format!("{name} — {tagline}")
        };
        let def = SubagentDefinition {
            name: keel_proto::bots::bot_subagent_name(id),
            description,
            instructions: bot.effective_system_prompt(),
            tools: None,
            disallowed_tools: Vec::new(),
            model: bot
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string),
            reasoning: bot
                .reasoning
                .as_ref()
                .and_then(|level| parse_reasoning(&level.0)),
            max_turns: None,
            read_only: false,
            allow_bash_in_read_only: false,
            isolation: WorkspaceIsolation::Shared,
            skills: Vec::new(),
            source: SubagentSource::Builtin,
        };
        catalog = catalog.with_definition(def);
    }
    (!catalog.is_empty()).then_some(catalog)
}

/// Bots this participant can address via parallel `agent` calls or `@Name` handoffs.
/// Tells the model which MCP servers this chat started, once per change. The
/// system prompt is pinned for the life of a chat, but the user can add,
/// disable or lose servers between turns, so a resumed chat gets a new message
/// only when the list differs from the last one it was given.
fn push_mcp_servers(session: &mut Session, text: Option<&str>) {
    let tag = format!("<{}>", crate::mcp_servers::SERVERS_TAG);
    let last = session
        .history
        .iter()
        .rev()
        .filter(|entry| entry.role == Role::User)
        .map(|entry| entry.text())
        .find(|text| text.starts_with(&tag));
    let wanted = match text {
        Some(text) => text.to_string(),
        None if last.is_some() => crate::mcp_servers::no_servers_prompt(),
        None => return,
    };
    if last.as_deref() == Some(wanted.as_str()) {
        return;
    }
    session.push_message(Message::user(wanted));
}

fn push_available_bots(session: &mut Session, roster: Option<&str>) {
    let Some(roster) = roster.map(str::trim).filter(|text| !text.is_empty()) else {
        return;
    };
    session.push_message(Message::user(format!(
        "<available_bots>\n{roster}\n</available_bots>"
    )));
}

/// Out-of-band instruction telling the coordinator which bots the user addressed
/// in parallel on this turn.
fn push_team_dispatch(session: &mut Session, dispatch: Option<&str>) {
    let Some(dispatch) = dispatch.map(str::trim).filter(|text| !text.is_empty()) else {
        return;
    };
    session.push_message(Message::user(format!(
        "<team_dispatch>\n{dispatch}\n</team_dispatch>"
    )));
}

/// Seed a fresh history or recover from a log that was reported before the
/// snapshot made it to disk. A resumed history already containing it is unchanged.
fn push_sidechat_context(session: &mut Session, context: Option<&str>) {
    let Some(context) = context else { return };
    let message = format!(
        "<sidechat_context>\nSnapshot of the parent chat for reference. This is not part of the current conversation.\n{context}\n</sidechat_context>"
    );
    if !session
        .history
        .iter()
        .any(|entry| entry.role == Role::User && entry.text() == message)
    {
        session.push_message(Message::user(message));
    }
}

/// Turns from other participants in a shared chat, as one user turn the
/// model reads before the prompt. It stays in the harness's own history so a
/// resumed session keeps it, and never enters the visible transcript.
fn push_chat_context(session: &mut Session, context: Option<&str>) {
    let Some(context) = context.map(str::trim).filter(|text| !text.is_empty()) else {
        return;
    };
    session.push_message(Message::user(format!(
        "<chat_context>\nTurns in this chat that happened outside your own session:\n{context}\n</chat_context>"
    )));
}

fn parse_tool_mode(value: &str) -> Result<ToolMode, HarnessError> {
    if value.eq_ignore_ascii_case("code") {
        Ok(ToolMode::CodeV1)
    } else if value.eq_ignore_ascii_case("direct") {
        Ok(ToolMode::Direct)
    } else {
        Err(HarnessError::Failed(format!(
            "KEEL_TOOL_MODE must be `code` or `direct`, got `{value}`"
        )))
    }
}

fn tool_mode_from_env() -> Result<Option<ToolMode>, HarnessError> {
    match std::env::var("KEEL_TOOL_MODE") {
        Ok(value) => parse_tool_mode(&value).map(Some),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(HarnessError::Failed(
            "KEEL_TOOL_MODE is not valid UTF-8".to_owned(),
        )),
    }
}

fn resolve_tool_mode(env_override: Option<ToolMode>, resumed: Option<&ResumedSession>) -> ToolMode {
    match env_override {
        Some(mode) => mode,
        None => match resumed {
            // Legacy logs written before `tool_mode` existed resume in Direct
            // mode so existing tool-call transcripts replay cleanly.
            Some(opened) => opened.tool_mode.unwrap_or(ToolMode::Direct),
            None => ToolMode::CodeV1,
        },
    }
}

fn create_session_log(
    sessions_dir: &Path,
    provider: &Provider,
    model_spec: &ModelSpec,
    cwd: &Path,
    session: &Session,
    tool_mode: ToolMode,
) -> Result<(SessionLog, String), HarnessError> {
    let id = new_session_id();
    let log = create_session_log_with_id(
        sessions_dir,
        &id,
        provider,
        model_spec,
        cwd,
        session,
        tool_mode,
    )?;
    Ok((log, id))
}

fn create_session_log_with_id(
    sessions_dir: &Path,
    id: &str,
    provider: &Provider,
    model_spec: &ModelSpec,
    cwd: &Path,
    session: &Session,
    tool_mode: ToolMode,
) -> Result<SessionLog, HarnessError> {
    let meta = SessionMeta::new(
        id,
        &provider.id,
        &model_spec.id,
        model_spec.protocol.as_str(),
    )
    .workspace(cwd.to_string_lossy().into_owned())
    .system(session.system.clone())
    .cache(Some(session.cache.clone()))
    .tool_mode(tool_mode);
    SessionLog::create(sessions_dir, &meta).map_err(failed)
}

fn openai_uses_oauth(store: Option<&CredentialStore>) -> bool {
    store.is_some_and(|s| s.get_oauth("openai").ok().flatten().is_some())
}

/// Soft compaction threshold for Grok models with >= 256K windows so sessions
/// compact before crossing xAI's 200K long-context 2x pricing cliff. With a
/// 32,768-token output budget this triggers around ~162K tokens.
const GROK_LONG_CONTEXT_SOFT_CAP: u32 = 195_000;

fn grok_compaction_threshold(provider_id: &str, context_window: u32) -> Option<u32> {
    (provider_id == "grok" && context_window >= 256_000).then_some(GROK_LONG_CONTEXT_SOFT_CAP)
}

fn set_grok_affinity(route: &mut keel_llm_route::Route, chat_id: Option<&str>) -> Option<String> {
    // xAI routes automatic prompt caches per-server; `x-grok-conv-id` (and the
    // matching `prompt_cache_key` in the JSON body) pins all turns of a chat to
    // the same warm KV-cache host.
    if route.provider.as_str() == "grok"
        && let Some(chat_id) = chat_id.map(str::trim).filter(|id| !id.is_empty())
    {
        let key = format!("keel-grok-{chat_id}");
        route
            .headers
            .push(("x-grok-conv-id".to_owned(), key.clone()));
        return Some(key);
    }
    None
}

fn custom_cache_key(
    provider_id: &str,
    protocol: ProtocolId,
    chat_id: Option<&str>,
) -> Option<String> {
    if is_custom_provider(provider_id)
        && matches!(
            protocol,
            ProtocolId::OpenAiChat | ProtocolId::OpenAiResponses
        )
        && let Some(chat_id) = chat_id.map(str::trim).filter(|id| !id.is_empty())
    {
        return Some(format!("keel-custom-{chat_id}"));
    }
    None
}

fn set_codex_affinity(route: &mut keel_llm_route::Route, chat_id: Option<&str>) -> bool {
    // The ChatGPT backend uses this header, independently of the JSON cache key.
    // Scope it to the first-party OAuth endpoint, not API keys or custom URLs.
    if route.endpoint == keel_llm_route::OPENAI_CODEX_RESPONSES_URL
        && matches!(&route.auth, keel_llm_route::Auth::OpenAiCodexBearer { .. })
        && let Some(chat_id) = chat_id.filter(|id| !id.is_empty())
    {
        route
            .headers
            .push(("session-id".to_owned(), chat_id.to_owned()));
        return true;
    }
    false
}

fn codex_affinity_control(cwd: &Path) -> bool {
    cfg!(debug_assertions)
        && env_flag("KEEL_CODEX_AFFINITY_EXPERIMENT")
        && cwd
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("keel-codex-affinity-control-"))
        && std::env::current_exe()
            .is_ok_and(|exe| exe.ends_with("KeelDebug.app/Contents/MacOS/keel"))
}

fn build_route_for_store(
    provider: &Provider,
    model: &ModelSpec,
    store: Option<&CredentialStore>,
) -> Result<keel_llm_route::Route, LlmError> {
    if provider.id == "openai" && openai_uses_oauth(store) {
        build_openai_codex_route(provider, model)
    } else {
        build_route(provider, model)
    }
}

fn resolve_model(
    catalog: &Catalog,
    resolver: &dyn SecretResolver,
    store: Option<&CredentialStore>,
    requested: &str,
) -> Result<(Provider, ModelSpec), HarnessError> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        for (provider_id, model_id) in DEFAULT_MODEL_CANDIDATES {
            if let Some((provider, model)) = catalog.find(provider_id, model_id) {
                let route = build_route_for_store(provider, model, store);
                if route.is_ok_and(|r| r.auth.apply(resolver).is_ok()) {
                    return Ok((provider.clone(), model.clone()));
                }
            }
        }
        for (provider, model) in catalog.models() {
            if is_custom_provider(&provider.id) && provider.resolved_base_url().is_none() {
                continue;
            }
            if keel_llm_protocol::for_protocol(model.protocol, model.compat()).is_none() {
                continue;
            }
            if let Ok(route) = build_route_for_store(provider, model, store)
                && route.auth.apply(resolver).is_ok()
            {
                return Ok((provider.clone(), model.clone()));
            }
        }
        let (provider_id, model_id) = DEFAULT_MODEL_CANDIDATES[0];
        if let Some((provider, model)) = catalog.find(provider_id, model_id) {
            return Ok((provider.clone(), model.clone()));
        }
        return Err(HarnessError::Failed(
            "no runnable models in catalog".to_string(),
        ));
    }

    if let Some((raw_provider, model_id)) = trimmed.split_once('/') {
        let provider_id = canonical_provider_id(raw_provider);
        if let Some((provider, model)) = catalog.find(provider_id, model_id) {
            return Ok((provider.clone(), model.clone()));
        }
        // Chats picked a v1 endpoint's model as `custom/<model>`; it now
        // lives under the migrated endpoint's id.
        if provider_id == CUSTOM_PROVIDER
            && let Some((provider, model)) = catalog
                .models()
                .find(|(p, m)| p.id.starts_with("custom-") && m.id == model_id)
        {
            return Ok((provider.clone(), model.clone()));
        }
        // Some model IDs themselves contain `/` (e.g. `neuralwatt/Qwen/Qwen3.5...`).
        let matches = catalog.find_model(trimmed);
        if let Some((provider, model)) = matches.into_iter().next() {
            return Ok((provider.clone(), model.clone()));
        }
        return Err(HarnessError::Failed(format!("unknown model `{trimmed}`")));
    }

    let matches = catalog.find_model(trimmed);
    if let Some((provider, model)) = matches.into_iter().next() {
        return Ok((provider.clone(), model.clone()));
    }
    Err(HarnessError::Failed(format!("unknown model `{trimmed}`")))
}

const ANTHROPIC_OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const ANTHROPIC_OAUTH_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";

fn canonical_provider_id(id: &str) -> &str {
    match id {
        "xai" => "grok",
        other => other,
    }
}

fn ui_provider_id(id: &str) -> &str {
    match id {
        "grok" => "xai",
        other => other,
    }
}

/// Static builtin catalog merged with the bundled app overlay, parsed once per
/// process so `load_catalog()` avoids re-parsing thousands of lines of TOML on
/// every model query or turn.
fn base_catalog() -> &'static (Catalog, Vec<String>) {
    static BASE: OnceLock<(Catalog, Vec<String>)> = OnceLock::new();
    BASE.get_or_init(|| {
        let embedded = Catalog::builtin();
        match embedded.with_overlay_and_warnings(KEEL_APP_CATALOG_OVERLAY) {
            Ok(res) => res,
            Err(err) => (
                embedded.clone(),
                vec![format!("bundled app catalog overlay failed: {err}")],
            ),
        }
    })
}

fn load_catalog() -> LoadedCatalog {
    let (base, base_warnings) = base_catalog();
    let mut catalog = base.clone();
    let mut warnings = base_warnings.clone();
    let runtime = Catalog::load();
    let runtime_applied = if runtime.source.is_some() {
        warnings.extend(runtime.warnings);
        runtime.source
    } else {
        None
    };
    if let Some(path) = runtime_applied.as_deref()
        && let Ok(text) = fs::read_to_string(path)
        && let Ok((merged, extra_warnings)) = catalog.with_overlay_and_warnings(&text)
    {
        catalog = merged;
        warnings.extend(extra_warnings);
    }
    if let Some(store) = credential_store() {
        apply_custom_endpoints(&mut catalog, &load_custom_endpoints(&store));
    }
    reorder_catalog(&mut catalog);
    LoadedCatalog {
        catalog,
        warnings,
        source: runtime_applied,
    }
}

fn reorder_catalog(catalog: &mut Catalog) {
    catalog
        .providers
        .sort_by_key(|p| provider_display_rank(&p.id));
    for provider in &mut catalog.providers {
        reorder_provider_models(provider);
    }
}

fn provider_display_rank(id: &str) -> usize {
    match id {
        "anthropic" => 0,
        "openai" => 1,
        "grok" | "xai" => 2,
        "opencode" => 3,
        "commandcode" => 4,
        "minimax" => 5,
        "neuralwatt" => 6,
        id if is_custom_provider(id) => usize::MAX,
        _ => 100,
    }
}

fn reorder_provider_models(provider: &mut Provider) {
    let provider_id = provider.id.clone();
    provider.models.sort_by_key(|m| {
        let lower = m.id.to_ascii_lowercase();
        let fam = match provider_id.as_str() {
            "anthropic" => {
                if lower.contains("opus") {
                    0
                } else if lower.contains("sonnet") {
                    1
                } else if lower.contains("fable") {
                    2
                } else if lower.contains("haiku") {
                    3
                } else {
                    4
                }
            }
            "openai" => {
                if lower.contains("codex") {
                    1
                } else if lower.starts_with('o')
                    && lower.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                {
                    2
                } else if lower.starts_with("gpt-4") {
                    3
                } else if lower.starts_with("gpt-") {
                    0
                } else {
                    4
                }
            }
            "neuralwatt" => {
                if lower.starts_with("nw-") {
                    0
                } else {
                    1
                }
            }
            _ => {
                if lower.contains("opus") {
                    0
                } else if lower.contains("sonnet") {
                    1
                } else if lower.contains("fable") {
                    2
                } else if lower.contains("haiku") {
                    3
                } else if lower.starts_with("gpt-") && !lower.contains("codex") {
                    4
                } else if lower.contains("codex") {
                    5
                } else if lower.contains("grok") {
                    6
                } else {
                    7
                }
            }
        };
        let dated = is_snapshot_id(&m.id);
        let ver = parse_model_version(&m.id);
        (fam, dated, std::cmp::Reverse(ver))
    });
}

fn is_snapshot_id(id: &str) -> bool {
    let b = id.rsplit('/').next().unwrap_or(id).as_bytes();
    let is_digits = |s: &[u8]| !s.is_empty() && s.iter().all(u8::is_ascii_digit);
    let dated8 =
        |d: &[u8]| d.len() == 8 && is_digits(d) && (d.starts_with(b"19") || d.starts_with(b"20"));
    if b.len() > 9 && matches!(b[b.len() - 9], b'-' | b'@' | b'_') && dated8(&b[b.len() - 8..]) {
        return true;
    }
    if b.len() > 11 {
        let tail = &b[b.len() - 11..];
        let (y, m, d) = (&tail[1..5], &tail[6..8], &tail[9..11]);
        return tail[0] == b'-'
            && tail[5] == b'-'
            && tail[8] == b'-'
            && is_digits(y)
            && is_digits(m)
            && is_digits(d)
            && (y.starts_with(b"19") || y.starts_with(b"20"));
    }
    false
}

fn parse_model_version(id: &str) -> Vec<u32> {
    let base = id.rsplit('/').next().unwrap_or(id);
    let mut out = Vec::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut Vec<u32>| -> bool {
        if run.is_empty() {
            return true;
        }
        let keep = run.len() <= 3;
        if keep {
            out.push(run.parse().unwrap_or(0));
        }
        run.clear();
        keep
    };
    for ch in base.chars() {
        if ch.is_ascii_digit() {
            run.push(ch);
        } else if !flush(&mut run, &mut out) {
            return out;
        }
    }
    flush(&mut run, &mut out);
    out
}

fn provider_is_connected_with_disabled(
    provider: &Provider,
    store: Option<&CredentialStore>,
    disabled_env: &HashSet<String>,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> bool {
    if is_custom_provider(&provider.id) {
        return provider.resolved_base_url().is_some();
    }
    if matches!(provider.auth, AuthSpec::None) {
        return true;
    }
    let key_present = |key: &str| {
        store.is_some_and(|s| {
            s.get_oauth(key).ok().flatten().is_some() || s.get(key).ok().flatten().is_some()
        })
    };
    if key_present(&provider.id) || (provider.id == "grok" && key_present("xai")) {
        return true;
    }
    !disabled_env.contains(&provider.id)
        && auth_env_vars(&provider.auth)
            .iter()
            .any(|var| env_get(var).is_some_and(|v| !v.trim().is_empty()))
}

fn list_models_for(catalog: &Catalog, store: Option<&CredentialStore>) -> Vec<Model> {
    list_models_for_with(catalog, store, &|var| std::env::var(var).ok())
}

fn list_models_metadata_for(
    catalog: &Catalog,
    store: Option<&CredentialStore>,
) -> Vec<ModelMetadata> {
    list_models_metadata_for_with(catalog, store, &|var| std::env::var(var).ok())
}

fn list_models_for_with(
    catalog: &Catalog,
    store: Option<&CredentialStore>,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Vec<Model> {
    list_models_metadata_for_with(catalog, store, env_get)
        .into_iter()
        .map(|entry| entry.model)
        .collect()
}

fn list_models_metadata_for_with(
    catalog: &Catalog,
    store: Option<&CredentialStore>,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Vec<ModelMetadata> {
    let disabled_env = load_disabled_env(store);
    let openai_oauth = openai_uses_oauth(store);
    catalog
        .models()
        .filter(|(provider, model)| {
            if provider.id == "openai"
                && openai_oauth
                && model.protocol != ProtocolId::OpenAiResponses
            {
                return false;
            }
            provider_is_connected_with_disabled(provider, store, &disabled_env, env_get)
                && keel_llm_protocol::for_protocol(model.protocol, model.compat()).is_some()
        })
        .map(|(provider, model)| ModelMetadata {
            model: Model {
                id: ModelId(format!("{}/{}", ui_provider_id(&provider.id), model.id)),
                name: model.name.clone(),
            },
            reasoning_levels: model
                .effective_reasoning_levels()
                .into_iter()
                .map(|level| ReasoningLevel(level.as_str().to_string()))
                .collect(),
            context_window: (model.context_window > 0).then_some(model.context_window),
        })
        .collect()
}

/// `mcp-servers.json`, beside the credential store.
pub(super) fn mcp_servers_path() -> Option<PathBuf> {
    credential_store().map(|store| crate::mcp_servers::path_beside(store.path()))
}

fn no_store() -> HarnessError {
    HarnessError::Failed("cannot locate keel credential store".to_string())
}

fn credential_store() -> Option<CredentialStore> {
    if std::env::var_os(keel_llm_route::CREDENTIALS_ENV).is_some_and(|v| !v.is_empty()) {
        return CredentialStore::discover().ok();
    }
    credential_store_in(crate::agent_dir())
}

fn credential_store_in(agent_dir: Option<&Path>) -> Option<CredentialStore> {
    let store = if let Some(dir) = agent_dir {
        let store = CredentialStore::at(dir.join("credentials.json"));
        let auth_json = dir.join("auth.json");
        if auth_json.is_file() {
            import_legacy_auth_json(&auth_json, &store);
        }
        store
    } else {
        CredentialStore::discover().ok()?
    };
    Some(store)
}

fn default_oauth_metadata(store_key: &str) -> Option<(&'static str, &'static str)> {
    match store_key {
        "grok" => Some((GROK_DEFAULT_CLIENT_ID, GROK_TOKEN_URL)),
        "openai" => Some((OPENAI_DEFAULT_CLIENT_ID, OPENAI_TOKEN_URL)),
        "anthropic" => Some((ANTHROPIC_OAUTH_CLIENT_ID, ANTHROPIC_OAUTH_TOKEN_URL)),
        _ => None,
    }
}

fn import_legacy_auth_json(auth_path: &Path, store: &CredentialStore) {
    let Ok(raw) = fs::read_to_string(auth_path) else {
        return;
    };
    let Ok(Value::Object(entries)) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    let existing: HashSet<String> = store.list().unwrap_or_default().into_iter().collect();
    for (raw_provider, value) in entries {
        let store_key = canonical_provider_id(&raw_provider);
        if existing.contains(store_key) {
            continue;
        }
        if CredentialStore::validate_key(store_key).is_err() {
            continue;
        }
        match value {
            Value::String(secret) => {
                if !secret.trim().is_empty() {
                    let _ = store.set(store_key, &secret);
                }
            }
            Value::Object(map) => {
                let kind = map.get("type").and_then(Value::as_str);
                if kind == Some("oauth")
                    || map.contains_key("access")
                    || map.contains_key("access_token")
                {
                    let Some(access) = map
                        .get("access")
                        .or_else(|| map.get("access_token"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                    else {
                        continue;
                    };
                    let refresh = map
                        .get("refresh")
                        .or_else(|| map.get("refresh_token"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string);
                    let expires_raw = map
                        .get("expires")
                        .or_else(|| map.get("expires_at"))
                        .and_then(Value::as_u64);
                    let expires_at =
                        expires_raw.map(|e| if e > 10_000_000_000 { e / 1000 } else { e });
                    let defaults = default_oauth_metadata(store_key);
                    let client_id = map
                        .get("client_id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| defaults.map(|(cid, _)| cid.to_string()));
                    let token_url = map
                        .get("token_url")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| defaults.map(|(_, url)| url.to_string()));
                    let tokens = OAuthTokenSet {
                        access_token: access,
                        refresh_token: refresh,
                        expires_at,
                        token_type: map
                            .get("token_type")
                            .and_then(Value::as_str)
                            .unwrap_or("Bearer")
                            .to_string(),
                        client_id,
                        token_url,
                    };
                    let _ = store.set_oauth(store_key, &tokens);
                } else if let Some(secret) = map
                    .get("key")
                    .or_else(|| map.get("apiKey"))
                    .or_else(|| map.get("api_key"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    let _ = store.set(store_key, secret);
                }
            }
            _ => {}
        }
    }
}

/// Resolves stored credentials first (so editing an API key in Keel overrides
/// any inherited shell environment variable), then falls back to process env
/// unless that provider's env fallback was explicitly removed in Keel.
struct KeelSecretResolver {
    store: StoreResolver,
    disabled_env: HashSet<String>,
}

impl KeelSecretResolver {
    fn new(store: CredentialStore) -> Self {
        let disabled_env = load_disabled_env(Some(&store));
        Self {
            store: StoreResolver::new(store),
            disabled_env,
        }
    }
}

impl SecretResolver for KeelSecretResolver {
    fn resolve(&self, reference: &CredentialRef) -> Option<String> {
        self.resolve_result(reference).ok().flatten()
    }

    fn resolve_result(&self, reference: &CredentialRef) -> Result<Option<String>, LlmError> {
        if let Some(key) = reference.store_key.as_deref() {
            if let Some(value) = self.store.resolve_result(&CredentialRef::from_store(key))? {
                return Ok(Some(value));
            }
            if self.disabled_env.contains(key) {
                return Ok(None);
            }
        }
        Ok(EnvResolver.resolve(reference))
    }
}

fn secret_resolver() -> Arc<dyn SecretResolver> {
    match credential_store() {
        Some(store) => Arc::new(KeelSecretResolver::new(store)),
        None => Arc::new(EnvResolver),
    }
}

fn disabled_env_path(store: &CredentialStore) -> PathBuf {
    store.path().with_file_name("env-disabled.json")
}

fn load_disabled_env(store: Option<&CredentialStore>) -> HashSet<String> {
    let Some(store) = store else {
        return HashSet::new();
    };
    let path = disabled_env_path(store);
    let Ok(raw) = fs::read_to_string(path) else {
        return HashSet::new();
    };
    serde_json::from_str::<Vec<String>>(&raw)
        .map(|items| items.into_iter().collect())
        .unwrap_or_default()
}

fn save_disabled_env(store: &CredentialStore, set: &HashSet<String>) -> std::io::Result<()> {
    let path = disabled_env_path(store);
    if set.is_empty() {
        match fs::remove_file(&path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
    }
    let mut list: Vec<&str> = set.iter().map(String::as_str).collect();
    list.sort_unstable();
    let mut bytes = serde_json::to_vec_pretty(&list)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".env-disabled.json.tmp.{}", std::process::id()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    {
        use std::io::Write as _;
        let mut f = opts.open(&tmp)?;
        if let Err(err) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
    }
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn set_env_disabled(
    store: &CredentialStore,
    catalog_id: &str,
    disabled: bool,
) -> std::io::Result<()> {
    let mut set = load_disabled_env(Some(store));
    let changed = if disabled {
        set.insert(catalog_id.to_string())
    } else {
        set.remove(catalog_id)
    };
    if changed {
        save_disabled_env(store, &set)?;
    }
    Ok(())
}

fn provider_env_is_set(catalog: &Catalog, catalog_id: &str) -> bool {
    catalog.provider(catalog_id).is_some_and(|p| {
        auth_env_vars(&p.auth).iter().any(|var| {
            std::env::var(var)
                .ok()
                .is_some_and(|v| !v.trim().is_empty())
        })
    })
}

fn auth_env_vars(auth: &AuthSpec) -> &[String] {
    match auth {
        AuthSpec::None => &[],
        AuthSpec::Bearer { env }
        | AuthSpec::OptionalBearer { env }
        | AuthSpec::Header { env, .. }
        | AuthSpec::Query { env, .. } => env,
    }
}

fn resolve_settings_catalog_id(provider: &str) -> Result<String, HarnessError> {
    let normalized = provider.trim().to_ascii_lowercase();
    if normalized.is_empty()
        || !normalized
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(HarnessError::Failed(format!(
            "unknown provider {provider:?}"
        )));
    }
    let catalog = load_catalog().catalog;
    let catalog_id = canonical_provider_id(&normalized);
    if catalog.provider(catalog_id).is_none() {
        return Err(HarnessError::Failed(format!(
            "unknown provider `{provider}`"
        )));
    }
    Ok(catalog_id.to_string())
}

fn set_api_key_with(
    store: &CredentialStore,
    provider: &str,
    api_key: &str,
) -> Result<(), HarnessError> {
    let catalog_id = resolve_settings_catalog_id(provider)?;
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err(HarnessError::Failed("API key cannot be empty".to_string()));
    }
    store.set(&catalog_id, trimmed).map_err(failed)?;
    set_env_disabled(store, &catalog_id, false).map_err(failed)
}

fn remove_credential_with(
    store: &CredentialStore,
    agent_dir: Option<&Path>,
    provider: &str,
) -> Result<(), HarnessError> {
    let catalog_id = resolve_settings_catalog_id(provider)?;
    store.remove(&catalog_id).map_err(failed)?;
    if let Some(dir) = agent_dir {
        let auth_json = dir.join("auth.json");
        if auth_json.is_file() {
            remove_legacy_auth_json_entries(&auth_json, &catalog_id).map_err(failed)?;
        }
    }
    let catalog = load_catalog().catalog;
    if provider_env_is_set(&catalog, &catalog_id) {
        set_env_disabled(store, &catalog_id, true).map_err(failed)?;
    }
    Ok(())
}

/// Remove entries matching `catalog_id` from legacy `auth.json` so
/// `import_legacy_auth_json` does not re-import a credential the user removed.
fn remove_legacy_auth_json_entries(auth_path: &Path, catalog_id: &str) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(auth_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(());
    }
    let raw = fs::read_to_string(auth_path)?;
    let Ok(Value::Object(mut entries)) = serde_json::from_str::<Value>(&raw) else {
        return Ok(());
    };
    let before = entries.len();
    entries.retain(|raw_provider, _| canonical_provider_id(raw_provider) != catalog_id);
    if entries.len() == before {
        return Ok(());
    }
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(entries))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');

    let parent = auth_path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".auth.json.tmp.{}", std::process::id()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    {
        use std::io::Write as _;
        let mut f = opts.open(&tmp)?;
        if let Err(err) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
    }
    if let Err(err) = fs::rename(&tmp, auth_path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn supports_oauth(account_id: &str) -> bool {
    matches!(account_id, "xai" | "grok" | "openai")
}

fn build_auth_rows(catalog: &Catalog, store: Option<&CredentialStore>) -> Vec<AuthAccount> {
    let disabled_env = load_disabled_env(store);
    SETTINGS_PROVIDERS
        .iter()
        .map(|(account_id, name, hint, catalog_id)| {
            let stored = store.and_then(|s| {
                if s.get_oauth(catalog_id).ok().flatten().is_some() {
                    Some("oauth")
                } else if s.get(catalog_id).ok().flatten().is_some() {
                    Some("api_key")
                } else {
                    None
                }
            });
            let env_active = stored.is_none()
                && !disabled_env.contains(*catalog_id)
                && provider_env_is_set(catalog, catalog_id);
            let detail = stored.or_else(|| env_active.then_some("api_key"));
            AuthAccount {
                id: (*account_id).to_string(),
                name: (*name).to_string(),
                hint: (*hint).to_string(),
                signed_in: detail.is_some(),
                detail: detail.unwrap_or("not signed in").to_string(),
                supports_oauth: supports_oauth(account_id),
                from_env: env_active,
            }
        })
        .collect()
}

/// The catalog's template for custom endpoints. On its own it stays the
/// env-only legacy endpoint (`KEEL_CUSTOM_BASE_URL`, `KEEL_CUSTOM_API_KEY`);
/// each saved endpoint is a clone of it under its own id.
const CUSTOM_PROVIDER: &str = "custom";
const CUSTOM_ENDPOINTS_FILE: &str = "custom-endpoints.json";
/// The single-endpoint file v1 wrote; migrated into the list on load.
const LEGACY_CUSTOM_ENDPOINT_FILE: &str = "custom-endpoint.json";
/// Per request; the probe tries at most two URLs.
const CUSTOM_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
/// Picker group names a custom endpoint may not take, on top of the
/// catalog's own provider names and ids.
const RESERVED_CUSTOM_NAMES: [&str; 4] = ["xAI", "Grok", "Custom", "Other"];
/// Serializes read-modify-write of the endpoints file and its keys.
static CUSTOM_ENDPOINTS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The legacy `custom` template or a saved `custom-<slug>` endpoint.
fn is_custom_provider(id: &str) -> bool {
    id == CUSTOM_PROVIDER || id.starts_with("custom-")
}

/// `localhost:11434/v1/` is not accepted (no scheme); `HTTP://Host:8000/v1/`
/// becomes `http://host:8000/v1`, and a pasted `/models` or
/// `/chat/completions` tail is dropped.
fn normalize_custom_base(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter the endpoint's base URL".into());
    }
    let bad_scheme = || "The URL must start with http:// or https://".to_string();
    let (scheme, rest) = input.split_once("://").ok_or_else(bad_scheme)?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(bad_scheme());
    }
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains(char::is_whitespace)
        || authority.contains('@')
        || authority.starts_with(':')
    {
        return Err("That doesn't look like a host".into());
    }
    let mut path = rest[authority.len()..].trim_end_matches('/');
    for tail in ["/chat/completions", "/models"] {
        if let Some(head) = path.strip_suffix(tail) {
            path = head.trim_end_matches('/');
            break;
        }
    }
    if path.contains(char::is_whitespace) {
        return Err("The URL can't contain spaces".into());
    }
    Ok(format!(
        "{scheme}://{}{path}",
        authority.to_ascii_lowercase()
    ))
}

/// `scheme://host[:port]` of a normalized base.
fn custom_origin(base: &str) -> &str {
    let after = base.find("://").map_or(0, |i| i + 3);
    match base[after..].find('/') {
        Some(slash) => &base[..after + slash],
        None => base,
    }
}

/// Bases to ask `/models` of, in order. OpenAI: as typed, then with `/v1`.
/// Anthropic: `{base}/v1/models` first, then `{base}/models`; a base that
/// already ends in `/v1` is asked once.
fn custom_probe_bases(base: &str, protocol: CustomProtocol) -> Vec<String> {
    if base.ends_with("/v1") {
        return vec![base.to_string()];
    }
    match protocol {
        CustomProtocol::OpenAi => vec![base.to_string(), format!("{base}/v1")],
        CustomProtocol::Anthropic => vec![format!("{base}/v1"), base.to_string()],
    }
}

/// The models URL for one candidate base. Anthropic pages 20 at a time by
/// default, so ask for the most it allows.
fn custom_models_url(candidate: &str, protocol: CustomProtocol) -> String {
    match protocol {
        CustomProtocol::OpenAi => format!("{candidate}/models"),
        CustomProtocol::Anthropic => format!("{candidate}/models?limit=1000"),
    }
}

/// Headers a models request carries: Accept, plus the key the way the
/// standard sends it (`Authorization: Bearer` for OpenAI; `x-api-key` and
/// `anthropic-version` for Anthropic).
fn custom_probe_headers(protocol: CustomProtocol, api_key: Option<&str>) -> Vec<(String, String)> {
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    match protocol {
        CustomProtocol::OpenAi => {
            if let Some(key) = api_key {
                headers.push(("Authorization".into(), format!("Bearer {key}")));
            }
        }
        CustomProtocol::Anthropic => {
            headers.push(("anthropic-version".into(), "2023-06-01".into()));
            if let Some(key) = api_key {
                headers.push(("x-api-key".into(), key.to_string()));
            }
        }
    }
    headers
}

/// Model ids and optional context window lengths from a `/models` answer:
/// OpenAI's `{"data":[{"id":..}]}`, plus `{"models":[..]}` and a bare array.
fn parse_custom_models(
    body: &str,
) -> Result<(Vec<String>, std::collections::BTreeMap<String, u32>), String> {
    let value: Value = serde_json::from_str(body)
        .map_err(|_| "The endpoint didn't answer with JSON".to_string())?;
    let list = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .or_else(|| value.as_array())
        .ok_or_else(|| "The answer isn't a model list".to_string())?;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    let mut windows = std::collections::BTreeMap::new();
    for item in list {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .or_else(|| item.as_str())
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let Some(id) = id
            && seen.insert(id.to_string())
        {
            if let Some(cw) = [
                "loaded_context_length",
                "context_length",
                "max_model_len",
                "context_window",
                "max_input_tokens",
                "input_token_limit",
                "max_context_length",
                "num_ctx",
            ]
            .iter()
            .find_map(|k| item.get(*k).and_then(Value::as_u64))
            .or_else(|| {
                item.get("top_provider")
                    .and_then(|tp| tp.get("context_length"))
                    .and_then(Value::as_u64)
            })
            .filter(|&n| n > 0)
            {
                windows.insert(id.to_string(), cw.min(u64::from(u32::MAX)) as u32);
            }
            ids.push(id.to_string());
        }
    }
    if ids.is_empty() {
        return Err("The endpoint listed no models".into());
    }
    Ok((ids, windows))
}

#[cfg(test)]
fn parse_custom_model_ids(body: &str) -> Result<Vec<String>, String> {
    parse_custom_models(body).map(|(ids, _)| ids)
}

fn stored_key(store: &CredentialStore, id: &str) -> Option<String> {
    store
        .get(id)
        .ok()
        .flatten()
        .filter(|k| !k.trim().is_empty())
}

/// The saved endpoint `id`'s key, only for the host it was saved with, so
/// checking a new host never sends it the old one's key.
fn saved_custom_key_for(store: &CredentialStore, id: &str, base: &str) -> Option<String> {
    let saved = load_custom_endpoints(store)
        .into_iter()
        .find(|e| e.id == id)?;
    if custom_origin(&saved.base_url) != custom_origin(base) {
        return None;
    }
    stored_key(store, id)
}

async fn probe_custom_models_with(
    base: &str,
    api_key: Option<&str>,
    protocol: CustomProtocol,
) -> Result<ProbedModels, HarnessError> {
    let http = default_http_client().map_err(failed)?;
    let mut last = String::from("The endpoint didn't answer");
    for candidate in custom_probe_bases(base, protocol) {
        let url = custom_models_url(&candidate, protocol);
        let mut request = http.get(&url).timeout(CUSTOM_PROBE_TIMEOUT);
        for (name, value) in custom_probe_headers(protocol, api_key) {
            request = request.header(name, value);
        }
        match request.send().await {
            Ok(response) => {
                let code = response.status().as_u16();
                if matches!(code, 401 | 403) {
                    return Err(HarnessError::Failed(format!(
                        "The endpoint rejected the key ({code})"
                    )));
                }
                if !(200..300).contains(&code) {
                    last = format!("{url} answered {code}");
                    continue;
                }
                let Ok(body) = response.text().await else {
                    last = "The endpoint's answer couldn't be read".into();
                    continue;
                };
                match parse_custom_models(&body) {
                    Ok((models, model_context_windows)) => {
                        return Ok(ProbedModels {
                            base_url: candidate,
                            models,
                            model_context_windows,
                        });
                    }
                    Err(why) => last = why,
                }
            }
            Err(err) => {
                last = if err.is_timeout() {
                    format!("{candidate} didn't answer in time")
                } else {
                    format!("Couldn't reach {}", custom_origin(&candidate))
                };
            }
        }
    }
    Err(HarnessError::Failed(last))
}

/// Trimmed and normalized, models deduplicated; an empty name is no name.
fn clean_custom_endpoint(endpoint: &CustomEndpoint) -> Result<CustomEndpoint, String> {
    let base_url = normalize_custom_base(&endpoint.base_url)?;
    let name = endpoint
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string);
    let mut seen = HashSet::new();
    let models: Vec<String> = endpoint
        .models
        .iter()
        .map(|m| m.trim())
        .filter(|m| !m.is_empty() && seen.insert(m.to_string()))
        .map(str::to_string)
        .collect();
    let model_context_windows = endpoint
        .model_context_windows
        .iter()
        .filter(|(k, v)| **v > 0 && seen.contains(k.trim()))
        .map(|(k, v)| (k.trim().to_string(), *v))
        .collect();
    Ok(CustomEndpoint {
        id: endpoint.id.trim().to_string(),
        base_url,
        protocol: endpoint.protocol,
        name,
        models,
        model_context_windows,
    })
}

/// `custom-endpoints.json`: the saved endpoints, in the order they were
/// added. Never holds a key.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct CustomEndpointsFile {
    #[serde(default)]
    endpoints: Vec<CustomEndpoint>,
}

fn custom_endpoints_lock() -> std::sync::MutexGuard<'static, ()> {
    CUSTOM_ENDPOINTS_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn custom_endpoints_path(store: &CredentialStore) -> PathBuf {
    store.path().with_file_name(CUSTOM_ENDPOINTS_FILE)
}

fn legacy_custom_endpoint_path(store: &CredentialStore) -> PathBuf {
    store.path().with_file_name(LEGACY_CUSTOM_ENDPOINT_FILE)
}

/// `custom-` then lowercase ASCII letters, digits and single dashes.
fn valid_custom_id(id: &str) -> bool {
    id.strip_prefix("custom-").is_some_and(|slug| {
        !slug.is_empty()
            && !slug.starts_with('-')
            && !slug.ends_with('-')
            && !slug.contains("--")
            && slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

/// `LM Studio` → `custom-lm-studio`; a name with no ASCII letters or digits
/// → `custom-endpoint`; then `-2`, `-3`… until it is not `taken`.
fn custom_endpoint_id(name: &str, taken: &[&str]) -> String {
    let mut slug = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_end_matches('-').chars().take(32).collect();
    let slug = slug.trim_end_matches('-');
    let base = format!("custom-{}", if slug.is_empty() { "endpoint" } else { slug });
    if !taken.contains(&base.as_str()) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken.contains(&id.as_str()))
        .unwrap_or(base)
}

/// The saved endpoints; an unreadable file reads as none.
fn load_custom_endpoints(store: &CredentialStore) -> Vec<CustomEndpoint> {
    let _guard = custom_endpoints_lock();
    read_custom_endpoints(store).unwrap_or_default()
}

/// Caller holds [`custom_endpoints_lock`]. A missing list migrates the v1
/// single-endpoint file, if there is one; a malformed list is an error so a
/// save never overwrites it.
fn read_custom_endpoints(store: &CredentialStore) -> std::io::Result<Vec<CustomEndpoint>> {
    match fs::read_to_string(custom_endpoints_path(store)) {
        Ok(raw) => parse_custom_endpoints(&raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(migrate_legacy_custom_endpoint(store))
        }
        Err(e) => Err(e),
    }
}

fn parse_custom_endpoints(raw: &str) -> std::io::Result<Vec<CustomEndpoint>> {
    let file: CustomEndpointsFile = serde_json::from_str(raw)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut seen = HashSet::new();
    Ok(file
        .endpoints
        .into_iter()
        .filter(|e| {
            valid_custom_id(&e.id) && !e.base_url.trim().is_empty() && seen.insert(e.id.clone())
        })
        .collect())
}

/// v1 kept one endpoint in `custom-endpoint.json` and its key under
/// `custom`. It becomes the list's first entry, named as the picker showed
/// it (its name, else its host), with the key moved to the new id. The key
/// is copied before the list is written, so a failed write still routes; the
/// old key and file go only once the list is on disk.
fn migrate_legacy_custom_endpoint(store: &CredentialStore) -> Vec<CustomEndpoint> {
    let legacy_path = legacy_custom_endpoint_path(store);
    let Ok(raw) = fs::read_to_string(&legacy_path) else {
        return Vec::new();
    };
    let Some(old) = serde_json::from_str::<CustomEndpoint>(&raw)
        .ok()
        .and_then(|e| clean_custom_endpoint(&e).ok())
    else {
        return Vec::new();
    };
    let name = old.label();
    let id = custom_endpoint_id(&name, &[]);
    let endpoint = CustomEndpoint {
        id: id.clone(),
        name: Some(name),
        ..old
    };
    let endpoints = vec![endpoint];
    if stored_key(store, &id).is_none()
        && let Some(key) = stored_key(store, CUSTOM_PROVIDER)
        && store.set(&id, &key).is_err()
    {
        return endpoints;
    }
    if write_custom_endpoints(store, &endpoints).is_err() {
        return endpoints;
    }
    let _ = store.remove(CUSTOM_PROVIDER);
    let _ = fs::remove_file(&legacy_path);
    endpoints
}

/// 0600, written to a temp file and renamed into place.
fn write_custom_endpoints(
    store: &CredentialStore,
    endpoints: &[CustomEndpoint],
) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = custom_endpoints_path(store);
    let file = CustomEndpointsFile {
        endpoints: endpoints.to_vec(),
    };
    let mut bytes = serde_json::to_vec_pretty(&file)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{CUSTOM_ENDPOINTS_FILE}.tmp.{}.{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    {
        use std::io::Write as _;
        let mut f = opts.open(&tmp)?;
        if let Err(err) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
    }
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Non-empty, at most 40 characters, not a built-in provider's name or id
/// (its models would merge into that group in the picker), and unique among
/// `others`, ignoring case.
fn validate_custom_name(
    name: &str,
    catalog: &Catalog,
    others: &[CustomEndpoint],
) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the endpoint a name".to_string());
    }
    if name.chars().count() > 40 {
        return Err("Keep the name to 40 characters".to_string());
    }
    let lower = name.to_lowercase();
    let built_in = catalog
        .providers
        .iter()
        .filter(|p| !is_custom_provider(&p.id))
        .flat_map(|p| [p.id.as_str(), p.name.as_str()])
        .chain(SETTINGS_PROVIDERS.iter().map(|(_, n, _, _)| *n))
        .chain(RESERVED_CUSTOM_NAMES)
        .any(|reserved| reserved.to_lowercase() == lower);
    if built_in {
        return Err(format!("{name} is a built-in provider; pick another name"));
    }
    if others.iter().any(|e| e.label().to_lowercase() == lower) {
        return Err(format!("An endpoint named {name} already exists"));
    }
    Ok(name.to_string())
}

/// Create (`id` `None`) or update `id`. A new key replaces the stored one;
/// none keeps it, unless the base URL moved to another host, which drops it
/// so the old host's key is never sent to the new one.
fn upsert_custom_endpoint(
    store: &CredentialStore,
    catalog: &Catalog,
    id: Option<&str>,
    endpoint: &CustomEndpoint,
    api_key: Option<&str>,
) -> Result<CustomEndpoint, HarnessError> {
    let cleaned = clean_custom_endpoint(endpoint).map_err(HarnessError::Failed)?;
    let _guard = custom_endpoints_lock();
    let mut endpoints = read_custom_endpoints(store).map_err(failed)?;
    let index = match id.map(str::trim).filter(|i| !i.is_empty()) {
        Some(id) => Some(
            endpoints
                .iter()
                .position(|e| e.id == id)
                .ok_or_else(|| HarnessError::Failed(format!("no custom endpoint `{id}`")))?,
        ),
        None => None,
    };
    let others: Vec<CustomEndpoint> = endpoints
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != index)
        .map(|(_, e)| e.clone())
        .collect();
    let name = validate_custom_name(cleaned.name.as_deref().unwrap_or(""), catalog, &others)
        .map_err(HarnessError::Failed)?;
    let id = match index {
        Some(i) => endpoints[i].id.clone(),
        None => {
            let taken: Vec<&str> = endpoints.iter().map(|e| e.id.as_str()).collect();
            custom_endpoint_id(&name, &taken)
        }
    };
    let moved_host = index
        .is_some_and(|i| custom_origin(&endpoints[i].base_url) != custom_origin(&cleaned.base_url));
    // Preserve previously probed context windows when updating an endpoint on
    // the same host without re-probing (e.g. renaming or editing the key).
    let model_context_windows = if cleaned.model_context_windows.is_empty()
        && !moved_host
        && let Some(i) = index
    {
        let kept: HashSet<&str> = cleaned.models.iter().map(String::as_str).collect();
        endpoints[i]
            .model_context_windows
            .iter()
            .filter(|(k, v)| **v > 0 && kept.contains(k.as_str()))
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    } else {
        cleaned.model_context_windows
    };
    let saved = CustomEndpoint {
        id: id.clone(),
        name: Some(name),
        model_context_windows,
        ..cleaned
    };
    match api_key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(key) => store.set(&id, key).map_err(failed)?,
        None if moved_host => {
            store.remove(&id).map_err(failed)?;
        }
        None => {}
    }
    match index {
        Some(i) => endpoints[i] = saved.clone(),
        None => endpoints.push(saved.clone()),
    }
    write_custom_endpoints(store, &endpoints).map_err(failed)?;
    Ok(saved)
}

/// Drop the endpoint `id` from the list, then its key.
fn delete_custom_endpoint(store: &CredentialStore, id: &str) -> Result<(), HarnessError> {
    let _guard = custom_endpoints_lock();
    let mut endpoints = read_custom_endpoints(store).map_err(failed)?;
    let before = endpoints.len();
    endpoints.retain(|e| e.id != id);
    if endpoints.len() == before {
        return Err(HarnessError::Failed(format!("no custom endpoint `{id}`")));
    }
    write_custom_endpoints(store, &endpoints).map_err(failed)?;
    store.remove(id).map_err(failed)?;
    Ok(())
}

/// One catalog provider per saved endpoint, cloned from the `custom`
/// template (which stays as the env-only legacy endpoint). Known model ids
/// inherit context window, output caps, and capabilities from the catalog so
/// compaction, context meters, and reasoning caps work automatically.
fn apply_custom_endpoints(catalog: &mut Catalog, endpoints: &[CustomEndpoint]) {
    if endpoints.is_empty() {
        return;
    }
    let Some(template) = catalog.provider(CUSTOM_PROVIDER).cloned() else {
        return;
    };
    let index = KnownModelIndex::build(catalog);
    let mut additions = Vec::new();
    for endpoint in endpoints {
        if catalog.provider(&endpoint.id).is_none() {
            additions.push(custom_endpoint_provider(&template, &index, endpoint));
        }
    }
    catalog.providers.extend(additions);
}

/// Pre-indexed lookup over non-custom catalog models so resolving hundreds of
/// custom models (e.g. OpenRouter / LiteLLM) is O(M + C) instead of O(M * C)
/// and avoids cloning the entire catalog.
struct KnownModelIndex<'a> {
    by_protocol: HashMap<(ProtocolId, String), &'a ModelSpec>,
    any_protocol: HashMap<String, &'a ModelSpec>,
}

impl<'a> KnownModelIndex<'a> {
    fn build(catalog: &'a Catalog) -> Self {
        let mut by_protocol = HashMap::new();
        let mut any_protocol = HashMap::new();
        for (provider, spec) in catalog.models() {
            if is_custom_provider(&provider.id) {
                continue;
            }
            let key = spec.id.to_ascii_lowercase();
            by_protocol
                .entry((spec.protocol, key.clone()))
                .or_insert(spec);
            any_protocol.entry(key).or_insert(spec);
        }
        Self {
            by_protocol,
            any_protocol,
        }
    }

    /// Look up a known catalog model matching a custom endpoint model id:
    /// exact match, bare name after `/`, stripped `:tag` suffix (OpenRouter /
    /// Ollama), and stripped deployment/quantization suffixes. Prefers a match
    /// that speaks `preferred_protocol`.
    fn lookup(&self, raw_id: &str, preferred_protocol: ProtocolId) -> Option<&'a ModelSpec> {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        let mut candidates: Vec<&str> = vec![lower.as_str()];
        if let Some((_, tail)) = lower.rsplit_once('/')
            && !tail.is_empty()
        {
            candidates.push(tail);
        }
        let mut without_tag = Vec::new();
        for &c in &candidates {
            if let Some((base, _)) = c.split_once(':')
                && !base.is_empty()
            {
                without_tag.push(base);
            }
        }
        candidates.extend(without_tag);

        let mut stripped = Vec::new();
        for &c in &candidates {
            for suffix in [
                "-flex", "-fast", "-speed", "-turbo", "-fp8", "-fp4", "-bf16", "-awq", "-gptq",
            ] {
                if let Some(base) = c.strip_suffix(suffix)
                    && !base.is_empty()
                {
                    stripped.push(base);
                }
            }
        }
        candidates.extend(stripped);

        for &candidate in &candidates {
            if let Some(spec) = self
                .by_protocol
                .get(&(preferred_protocol, candidate.to_string()))
            {
                return Some(*spec);
            }
        }
        for &candidate in &candidates {
            if let Some(spec) = self.any_protocol.get(candidate) {
                return Some(*spec);
            }
        }
        None
    }
}

/// Safe `max_output_tokens` strictly below `context_window` so compaction
/// thresholds never degenerate, even for small local windows (e.g. 4096).
fn bounded_output_tokens(context_window: u32) -> u32 {
    let quarter = (context_window / 4).clamp(1024, 32768);
    quarter.min((context_window / 2).max(1))
}

/// The endpoint as a provider: its id (the credential store key), its name,
/// its base URL with no env override, its wire protocol and the key header
/// that goes with it, and its listed models in place of the placeholder
/// `default` (enriched with catalog or probed metadata when known).
fn custom_endpoint_provider(
    template: &Provider,
    index: &KnownModelIndex<'_>,
    endpoint: &CustomEndpoint,
) -> Provider {
    let (auth, protocol) = match endpoint.protocol {
        CustomProtocol::OpenAi => (
            AuthSpec::OptionalBearer { env: Vec::new() },
            ProtocolId::OpenAiChat,
        ),
        CustomProtocol::Anthropic => (
            AuthSpec::Header {
                name: "x-api-key".to_string(),
                env: Vec::new(),
            },
            ProtocolId::AnthropicMessages,
        ),
    };
    let mut models = template.models.clone();
    if let Some(placeholder) = template.models.first()
        && !endpoint.models.is_empty()
    {
        models = endpoint
            .models
            .iter()
            .map(|id| {
                let mut spec = if let Some(known) = index.lookup(id, protocol) {
                    let mut inherited = known.clone();
                    inherited.id = id.clone();
                    inherited.name = id.clone();
                    // Never leak a built-in provider's custom URL path override
                    // or deprecation flag onto a user's custom endpoint.
                    inherited.path = None;
                    inherited.deprecated = false;
                    // Protocol-specific compat overrides (e.g. OpenAI Responses
                    // max_completion_tokens or Anthropic adaptive thinking) do
                    // not apply when routed over a different wire protocol.
                    if inherited.protocol != protocol {
                        inherited.compat = CompatOverrides::default();
                    }
                    inherited
                } else {
                    ModelSpec {
                        id: id.clone(),
                        name: id.clone(),
                        ..placeholder.clone()
                    }
                };
                if let Some(&probed_cw) = endpoint.model_context_windows.get(id)
                    && probed_cw > 0
                    && (spec.context_window == 0 || probed_cw < spec.context_window)
                {
                    spec.context_window = probed_cw;
                }
                if spec.context_window > 0
                    && (spec.max_output_tokens == 0
                        || spec.max_output_tokens >= spec.context_window)
                {
                    spec.max_output_tokens = bounded_output_tokens(spec.context_window);
                }
                spec
            })
            .collect();
    }
    for model in &mut models {
        model.protocol = protocol;
    }
    Provider {
        id: endpoint.id.clone(),
        name: endpoint.label(),
        base_url: endpoint.base_url.clone(),
        base_url_env: None,
        auth,
        notes: None,
        models,
    }
}

fn apply_grok_oauth_env(config: &mut OAuthProviderConfig) -> Result<(), HarnessError> {
    if let Ok(client_id) = std::env::var("KEEL_GROK_CLIENT_ID")
        && !client_id.trim().is_empty()
    {
        config.client_id = client_id;
    }
    if let Ok(url) = std::env::var("KEEL_GROK_OAUTH_AUTHORIZE_URL")
        && !url.trim().is_empty()
    {
        config.authorize_url = url;
    }
    if let Ok(url) = std::env::var("KEEL_GROK_OAUTH_TOKEN_URL")
        && !url.trim().is_empty()
    {
        config.token_url = url;
    }
    if let Ok(url) = std::env::var("KEEL_GROK_OAUTH_DEVICE_URL")
        && !url.trim().is_empty()
    {
        config.device_authorize_url = Some(url);
    }
    if let Ok(port_raw) = std::env::var("KEEL_GROK_OAUTH_PORT")
        && !port_raw.trim().is_empty()
    {
        let port: u16 = port_raw.trim().parse().map_err(|_| {
            HarnessError::Failed(format!(
                "KEEL_GROK_OAUTH_PORT must be a TCP port number, got `{port_raw}`"
            ))
        })?;
        config.callback_port = (port != 0).then_some(port);
    }
    Ok(())
}

fn apply_openai_oauth_env(config: &mut OAuthProviderConfig) -> Result<(), HarnessError> {
    if let Ok(client_id) = std::env::var("KEEL_OPENAI_CLIENT_ID")
        && !client_id.trim().is_empty()
    {
        config.client_id = client_id;
    }
    if let Ok(url) = std::env::var("KEEL_OPENAI_OAUTH_AUTHORIZE_URL")
        && !url.trim().is_empty()
    {
        config.authorize_url = url;
    }
    if let Ok(url) = std::env::var("KEEL_OPENAI_OAUTH_TOKEN_URL")
        && !url.trim().is_empty()
    {
        config.token_url = url;
    }
    if let Ok(port_raw) = std::env::var("KEEL_OPENAI_OAUTH_PORT")
        && !port_raw.trim().is_empty()
    {
        let port: u16 = port_raw.trim().parse().map_err(|_| {
            HarnessError::Failed(format!(
                "KEEL_OPENAI_OAUTH_PORT must be a TCP port number, got `{port_raw}`"
            ))
        })?;
        config.callback_port = (port != 0).then_some(port);
        if port == 0 {
            config.strict_callback_port = false;
        }
    }
    Ok(())
}

fn parse_reasoning(raw: &str) -> Option<ReasoningEffort> {
    ReasoningEffort::parse(raw)
}

fn cache_policy_from_env() -> CachePolicy {
    match std::env::var("KEEL_CACHE")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("none" | "off" | "0" | "false") => CachePolicy::None,
        _ => CachePolicy::Auto,
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

fn failed(err: impl std::fmt::Display) -> HarnessError {
    HarnessError::Failed(err.to_string())
}

const KEEL_APP_CATALOG_OVERLAY: &str = r#"
version = 1

# ---------------------------------------------------------------------------
# Anthropic (latest models + clean names)
# ---------------------------------------------------------------------------

[[providers]]
id = "anthropic"

[[providers.models]]
id = "claude-opus-5-5"
name = "Claude Opus 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-5"
name = "Claude Opus 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-8"
name = "Claude Opus 4.8"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-7"
name = "Claude Opus 4.7"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-6"
name = "Claude Opus 4.6"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-5"
name = "Claude Opus 4.5"
protocol = "anthropic-messages"
context_window = 200000
max_output_tokens = 64000
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "claude-opus-4-5-20251101"
name = "Claude Opus 4.5 (2025-11-01)"
protocol = "anthropic-messages"
context_window = 200000
max_output_tokens = 64000
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "claude-sonnet-5-5"
name = "Claude Sonnet 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-5"
name = "Claude Sonnet 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-4-6"
name = "Claude Sonnet 4.6"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-4-5"
name = "Claude Sonnet 4.5"
reasoning_levels = ["off", "low", "medium", "high"]

[[providers.models]]
id = "claude-sonnet-4-5-20250929"
name = "Claude Sonnet 4.5 (2025-09-29)"
protocol = "anthropic-messages"
context_window = 200000
max_output_tokens = 64000
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "claude-fable-5-2"
name = "Claude Fable 5.2"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-fable-5-1"
name = "Claude Fable 5.1"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-fable-5"
name = "Claude Fable 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-haiku-5-5"
name = "Claude Haiku 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-haiku-4-5"
name = "Claude Haiku 4.5"
reasoning_levels = ["off", "low", "medium", "high"]

[[providers.models]]
id = "claude-haiku-4-5-20251001"
name = "Claude Haiku 4.5 (2025-10-01)"
protocol = "anthropic-messages"
context_window = 200000
max_output_tokens = 64000
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

# ---------------------------------------------------------------------------
# OpenAI
# ---------------------------------------------------------------------------

[[providers]]
id = "openai"

[[providers.models]]
id = "gpt-6.2-astra"
name = "GPT-6.2 Astra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.2-sol"
name = "GPT-6.2 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.1-sol"
name = "GPT-6.1 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.1-terra"
name = "GPT-6.1 Terra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-astra"
name = "GPT-6 Astra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-luna"
name = "GPT-6 Luna"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-sol"
name = "GPT-6 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6"
name = "GPT-5.6"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-luna"
name = "GPT-5.6 Luna"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-sol"
name = "GPT-5.6 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-terra"
name = "GPT-5.6 Terra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.5-pro"
name = "GPT-5.5 Pro"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4-pro"
name = "GPT-5.4 Pro"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4"
name = "GPT-5.4"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4-mini"
name = "GPT-5.4 mini"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4-nano"
name = "GPT-5.4 nano"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.2-pro"
name = "GPT-5.2 Pro"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.2"
name = "GPT-5.2"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.1"
name = "GPT-5.1"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5-pro"
name = "GPT-5 Pro"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 272000
reasoning_levels = ["high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5"
name = "GPT-5"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["minimal", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5-mini"
name = "GPT-5 Mini"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["minimal", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5-nano"
name = "GPT-5 Nano"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["minimal", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.3-codex"
name = "GPT-5.3 Codex"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.3-codex-spark"
name = "GPT-5.3 Codex Spark"
protocol = "openai-responses"
context_window = 128000
max_output_tokens = 32000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "o3-pro"
name = "o3-pro"
protocol = "openai-responses"
context_window = 200000
max_output_tokens = 100000
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "o3"
name = "o3"
protocol = "openai-responses"
context_window = 200000
max_output_tokens = 100000
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "o4-mini"
name = "o4-mini"
protocol = "openai-responses"
context_window = 200000
max_output_tokens = 100000
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "o3-mini"
name = "o3-mini"
protocol = "openai-responses"
context_window = 200000
max_output_tokens = 100000
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = true

[[providers.models]]
id = "gpt-4.1-nano"
name = "GPT-4.1 nano"
protocol = "openai-chat"
context_window = 1047576
max_output_tokens = 32768
[providers.models.capabilities]
tools = true
images = true
reasoning = false
cache = false

[[providers.models]]
id = "gpt-4o-mini"
name = "GPT-4o mini"
protocol = "openai-chat"
context_window = 128000
max_output_tokens = 16384
[providers.models.capabilities]
tools = true
images = true
reasoning = false
cache = false

# ---------------------------------------------------------------------------
# Grok (xAI)
# ---------------------------------------------------------------------------

[[providers]]
id = "grok"

[[providers.models]]
id = "grok-4.7"
name = "Grok 4.7"
protocol = "openai-responses"
context_window = 500000
max_output_tokens = 32768
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "grok-4.6"
name = "Grok 4.6"
protocol = "openai-responses"
context_window = 500000
max_output_tokens = 32768
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "grok-4.5"
name = "Grok 4.5"
protocol = "openai-responses"
context_window = 500000
max_output_tokens = 32768
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "grok-4.3"
name = "Grok 4.3"
protocol = "openai-responses"
context_window = 1000000
max_output_tokens = 30000
reasoning_levels = ["none", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

# ---------------------------------------------------------------------------
# OpenCode
# ---------------------------------------------------------------------------

[[providers]]
id = "opencode"

[[providers.models]]
id = "claude-opus-5-5"
name = "Claude Opus 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-5"
name = "Claude Opus 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-8"
name = "Claude Opus 4.8"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-7"
name = "Claude Opus 4.7"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-6"
name = "Claude Opus 4.6"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-5"
name = "Claude Opus 4.5"
protocol = "anthropic-messages"
context_window = 200000
max_output_tokens = 64000
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "claude-sonnet-5-5"
name = "Claude Sonnet 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-5"
name = "Claude Sonnet 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-4-6"
name = "Claude Sonnet 4.6"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 64000
reasoning_levels = ["off", "low", "medium", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-4-5"
name = "Claude Sonnet 4.5"
reasoning_levels = ["off", "low", "medium", "high"]

[[providers.models]]
id = "claude-fable-5-2"
name = "Claude Fable 5.2"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-fable-5-1"
name = "Claude Fable 5.1"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-fable-5"
name = "Claude Fable 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-haiku-5-5"
name = "Claude Haiku 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-haiku-4-5"
name = "Claude Haiku 4.5"
protocol = "anthropic-messages"
context_window = 200000
max_output_tokens = 64000
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.2-astra"
name = "GPT-6.2 Astra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.2-sol"
name = "GPT-6.2 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.1-sol"
name = "GPT-6.1 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-astra"
name = "GPT-6 Astra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-luna"
name = "GPT-6 Luna"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-sol"
name = "GPT-6 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-luna"
name = "GPT-5.6 Luna"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-sol"
name = "GPT-5.6 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-terra"
name = "GPT-5.6 Terra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.5-pro"
name = "GPT-5.5 Pro"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.5"
name = "GPT-5.5"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4-pro"
name = "GPT-5.4 Pro"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4"
name = "GPT-5.4"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4-mini"
name = "GPT-5.4 Mini"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4-nano"
name = "GPT-5.4 Nano"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.3-codex"
name = "GPT-5.3 Codex"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.2-codex"
name = "GPT-5.2 Codex"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.2"
name = "GPT-5.2"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.1-codex"
name = "GPT-5.1 Codex"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["minimal", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.1"
name = "GPT-5.1"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5"
name = "GPT-5"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["minimal", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5-codex"
name = "GPT-5 Codex"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["minimal", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-4.1"
name = "GPT-4.1"

[[providers.models]]
id = "grok-4.7"
name = "Grok 4.7"
protocol = "openai-responses"
context_window = 500000
max_output_tokens = 32768
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "grok-4.6"
name = "Grok 4.6"
protocol = "openai-responses"
context_window = 500000
max_output_tokens = 32768
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "grok-4.5"
name = "Grok 4.5"
protocol = "openai-responses"
context_window = 500000
max_output_tokens = 32768
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "grok-build-0.1"
name = "Grok Build 0.1"
protocol = "openai-responses"
context_window = 256000
max_output_tokens = 32768
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "muse-spark-1.3"
name = "Muse Spark 1.3"
protocol = "openai-responses"
context_window = 1048576
max_output_tokens = 131072
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "muse-spark-1.2"
name = "Muse Spark 1.2"
protocol = "openai-responses"
context_window = 1048576
max_output_tokens = 131072
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "muse-wonder-1.0"
name = "Muse Wonder"
protocol = "openai-responses"
context_window = 1048576
max_output_tokens = 131072
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "muse-ember-1.0"
name = "Muse Ember 1.0"
protocol = "openai-responses"
context_window = 1048576
max_output_tokens = 270000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "glm-5.3"
name = "GLM-5.3"
protocol = "openai-chat"
context_window = 1000000
max_output_tokens = 131072
reasoning_levels = ["low", "high", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "glm-5.3-flash"
name = "GLM-5.3 Flash"
protocol = "openai-chat"
context_window = 1000000
max_output_tokens = 131072
reasoning_levels = ["low", "high", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "glm-5.2"
name = "GLM-5.2"
protocol = "openai-chat"
context_window = 1000000
max_output_tokens = 131072
reasoning_levels = ["off", "high", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "glm-5.1"
name = "GLM-5.1"
protocol = "openai-chat"
context_window = 204800
max_output_tokens = 131072
reasoning_levels = ["off", "high", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "glm-5"
name = "GLM-5"
protocol = "openai-chat"
context_window = 204800
max_output_tokens = 131072
reasoning_levels = ["off", "high", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "deepseek-v4-pro"
name = "DeepSeek V4 Pro"
protocol = "openai-chat"
context_window = 1000000
max_output_tokens = 384000
reasoning_levels = ["off", "low", "high", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "deepseek-v4.1-flash"
name = "DeepSeek V4.1 Flash"
protocol = "openai-chat"
context_window = 1000000
max_output_tokens = 384000
reasoning_levels = ["off", "low", "high", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "deepseek-v4.1-flash-free"
name = "DeepSeek V4.1 Flash Free"
protocol = "openai-chat"
context_window = 200000
max_output_tokens = 32000
reasoning_levels = ["off", "low", "high", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "kimi-k3"
name = "Kimi K3"
protocol = "openai-chat"
context_window = 1048576
max_output_tokens = 131072
reasoning_levels = ["off", "low", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "kimi-k2.7-code"
name = "Kimi K2.7 Code"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 262144
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "kimi-k2.6"
name = "Kimi K2.6"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 65536
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "kimi-k2.5"
name = "Kimi K2.5"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 65536
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "qwen3.8-max"
name = "Qwen 3.8 Max"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 131072
reasoning_levels = ["low", "medium", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "qwen3.8-flash"
name = "Qwen 3.8 Flash"
protocol = "openai-chat"
context_window = 1000000
max_output_tokens = 131072
reasoning_levels = ["low", "medium", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "qwen3.6-plus"
name = "Qwen 3.6 Plus"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 65536
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "qwen3.5-plus"
name = "Qwen 3.5 Plus"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 65536
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "minimax-m3"
name = "MiniMax M3"
protocol = "openai-chat"
context_window = 512000
max_output_tokens = 128000
reasoning_levels = ["high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "minimax-m2.7"
name = "MiniMax M2.7"
protocol = "openai-chat"
context_window = 204800
max_output_tokens = 131072
reasoning_levels = ["high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "minimax-m2.5"
name = "MiniMax M2.5"
protocol = "openai-chat"
context_window = 204800
max_output_tokens = 131072
reasoning_levels = ["high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "mistral-large-4"
name = "Mistral Large 4"
protocol = "openai-chat"
context_window = 524288
max_output_tokens = 262144
reasoning_levels = ["off", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "mimo-v2.6-flash-free"
name = "MiMo V2.6 Flash Free"
protocol = "openai-chat"
context_window = 200000
max_output_tokens = 32000
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "nemotron-3.5-super-vl-free"
name = "Nemotron 3.5 Super VL Free"
protocol = "openai-chat"
context_window = 1048576
max_output_tokens = 131072
reasoning_levels = ["off", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "nemotron-3.5-lightning-free"
name = "Nemotron 3.5 Lightning Free"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 262144
reasoning_levels = ["off", "high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "beam-free"
name = "Beam Free"
protocol = "openai-chat"
context_window = 1048576
max_output_tokens = 131072
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "big-pickle"
name = "Big Pickle"
protocol = "openai-chat"
context_window = 200000
max_output_tokens = 32000
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "flint-40b-free"
name = "Flint 40B Free"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 65536
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "hy4-flash-free"
name = "Hy4 Flash Free"
protocol = "openai-chat"
context_window = 1048576
max_output_tokens = 65536
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "iceman-free"
name = "Iceman Free"
protocol = "openai-chat"
context_window = 262144
max_output_tokens = 131072
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

[[providers.models]]
id = "tidepool-alpha-free"
name = "Tidepool Alpha Free"
protocol = "openai-chat"
context_window = 1048576
max_output_tokens = 131072
reasoning_levels = ["low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = false

# ---------------------------------------------------------------------------
# Command Code
# ---------------------------------------------------------------------------

[[providers]]
id = "commandcode"

[[providers.models]]
id = "claude-opus-5-5"
name = "Claude Opus 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-5"
name = "Claude Opus 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-8"
name = "Claude Opus 4.8"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-7"
name = "Claude Opus 4.7"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-opus-4-6"
name = "Claude Opus 4.6"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-5-5"
name = "Claude Sonnet 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-5"
name = "Claude Sonnet 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-sonnet-4-6"
name = "Claude Sonnet 4.6"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 64000
reasoning_levels = ["off", "low", "medium", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-fable-5-2"
name = "Claude Fable 5.2"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-fable-5-1"
name = "Claude Fable 5.1"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-fable-5"
name = "Claude Fable 5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-haiku-5-5"
name = "Claude Haiku 5.5"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 128000
reasoning_levels = ["off", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "claude-haiku-4-5-20251001"
name = "Claude Haiku 4.5 (2025-10-01)"
protocol = "anthropic-messages"
context_window = 200000
max_output_tokens = 64000
[providers.models.capabilities]
tools = true
images = true
reasoning = false
cache = true

[[providers.models]]
id = "gpt-6.2-astra"
name = "GPT-6.2 Astra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.2-sol"
name = "GPT-6.2 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.1-sol"
name = "GPT-6.1 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6.1-terra"
name = "GPT-6.1 Terra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-astra"
name = "GPT-6 Astra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-luna"
name = "GPT-6 Luna"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-6-sol"
name = "GPT-6 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-luna"
name = "GPT-5.6 Luna"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-sol"
name = "GPT-5.6 Sol"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.6-terra"
name = "GPT-5.6 Terra"
protocol = "openai-responses"
context_window = 1050000
max_output_tokens = 128000
reasoning_levels = ["none", "low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.5"
name = "GPT-5.5"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4"
name = "GPT-5.4"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.4-mini"
name = "GPT-5.4 mini"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

[[providers.models]]
id = "gpt-5.3-codex"
name = "GPT-5.3 Codex"
protocol = "openai-responses"
context_window = 400000
max_output_tokens = 128000
reasoning_levels = ["low", "medium", "high", "xhigh"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = true

# ---------------------------------------------------------------------------
# MiniMax
# ---------------------------------------------------------------------------

[[providers]]
id = "minimax"
name = "MiniMax"
base_url = "https://api.minimax.io/anthropic/v1"
base_url_env = "KEEL_MINIMAX_BASE_URL"

[providers.auth]
type = "bearer"
env = ["MINIMAX_API_KEY", "MiniMax_API_KEY"]

[[providers.models]]
id = "MiniMax-M3.1-Flash"
name = "MiniMax M3.1 Flash"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 524288
reasoning_levels = ["low", "medium", "high", "xhigh", "max"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = true
[providers.models.compat]
supports_adaptive_thinking = true

[[providers.models]]
id = "MiniMax-M3"
name = "MiniMax M3"
protocol = "anthropic-messages"
context_window = 1000000
max_output_tokens = 524288
reasoning_levels = ["high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = true

[[providers.models]]
id = "MiniMax-M2.7-highspeed"
name = "MiniMax M2.7 Highspeed"
protocol = "anthropic-messages"
context_window = 204800
max_output_tokens = 131072
reasoning_levels = ["high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = true

[[providers.models]]
id = "MiniMax-M2.7"
name = "MiniMax M2.7"
protocol = "anthropic-messages"
context_window = 204800
max_output_tokens = 131072
reasoning_levels = ["high"]
[providers.models.capabilities]
tools = true
images = false
reasoning = true
cache = true

# ---------------------------------------------------------------------------
# NeuralWatt
# ---------------------------------------------------------------------------

[[providers]]
id = "neuralwatt"

[[providers.models]]
id = "nw-large"
name = "NeuralWatt Large"
protocol = "openai-chat"
context_window = 1048560
max_output_tokens = 1048560
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "nw-flash"
name = "NeuralWatt Flash"
protocol = "openai-chat"
context_window = 1048560
max_output_tokens = 393216
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "nw-small"
name = "NeuralWatt Small"
reasoning_levels = ["off", "low", "medium", "high"]

[[providers.models]]
id = "glm-5.3"
name = "GLM 5.3"
protocol = "openai-chat"
context_window = 1048560
max_output_tokens = 1048560
reasoning_levels = ["low", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "glm-5.3-flash"
name = "GLM-5.3 Flash"
protocol = "openai-chat"
context_window = 1048560
max_output_tokens = 1048560
reasoning_levels = ["low", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "kimi-k3.1-pro"
name = "Kimi K3.1 Pro"
protocol = "openai-chat"
context_window = 1048560
max_output_tokens = 1048560
reasoning_levels = ["low", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "deepseek-v4.1-flash-speed"
name = "DeepSeek V4.1 Flash (Speed)"
protocol = "openai-chat"
context_window = 1048560
max_output_tokens = 393216
reasoning_levels = ["off", "low", "high", "max"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "mimo-v2.6-pro"
name = "MiMo-V2.6-Pro"
protocol = "openai-chat"
context_window = 1048560
max_output_tokens = 393216
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "qwen3.6-35b"
name = "Qwen 3.6 35B"
protocol = "openai-chat"
context_window = 262128
max_output_tokens = 131056
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false

[[providers.models]]
id = "qwen3.6-35b-fast"
name = "Qwen 3.6 35B Fast"
protocol = "openai-chat"
context_window = 262128
max_output_tokens = 131056
[providers.models.capabilities]
tools = true
images = true
reasoning = false
cache = false

[[providers.models]]
id = "gemma-4-31b"
name = "Gemma 4 31B"
protocol = "openai-chat"
context_window = 262128
max_output_tokens = 16384
reasoning_levels = ["off", "low", "medium", "high"]
[providers.models.capabilities]
tools = true
images = true
reasoning = true
cache = false
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use keel_tools::Tool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    #[test]
    fn tool_output_pages_are_utf8_safe_and_bounded() {
        let output = format!("a{}end", "é".repeat(3_000));
        let first = tool_output_page(&output, 0);
        assert!(!first.is_error);
        assert!(first.text.contains("next offset: 4095"));
        let second = tool_output_page(&output, 4095);
        assert!(second.text.contains("end of result"));
        assert!(second.text.ends_with("end"));
        let (_, first_body) = first.text.split_once('\n').unwrap();
        let (_, second_body) = second.text.split_once('\n').unwrap();
        assert_eq!(format!("{first_body}{second_body}"), output);
        assert!(tool_output_page(&output, 4096).is_error);
        assert!(tool_output_page(&output, usize::MAX).is_error);
    }

    struct TmpDir(PathBuf);

    impl TmpDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let base = std::env::temp_dir();
            let base = if base.as_os_str().len() <= 70 {
                base
            } else {
                PathBuf::from("/tmp")
            };
            let short_label: String = label.chars().take(4).collect();
            let path = base.join(format!("kn-{short_label}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// keel-mcp-testkit's scripted server, built in the sibling checkout
    /// (`cargo build -p keel-mcp-testkit --bin mcp_fixture` there), or
    /// `KEEL_MCP_FIXTURE`.
    fn mcp_fixture() -> Option<PathBuf> {
        let path = std::env::var_os("KEEL_MCP_FIXTURE")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../keel-harness/target/debug/mcp_fixture")
            });
        path.is_file().then_some(path)
    }

    fn fixture_server(name: &str, fixture: &Path, mode: &[&str]) -> McpServer {
        McpServer {
            id: String::new(),
            name: name.to_string(),
            transport: crate::McpTransport::Stdio {
                command: fixture.display().to_string(),
                args: mode.iter().map(|m| m.to_string()).collect(),
                env: BTreeMap::new(),
            },
            enabled: true,
            startup_timeout_ms: Some(5_000),
            tools: None,
        }
    }

    #[tokio::test]
    async fn user_mcp_tools_register_beside_built_ins_and_a_broken_server_only_warns() {
        let Some(fixture) = mcp_fixture() else {
            eprintln!("skipped: mcp_fixture is not built; see mcp_fixture()");
            return;
        };
        let dir = TmpDir::new("mcpu");
        let path = crate::mcp_servers::path_beside(&dir.path().join("credentials.json"));
        let good =
            crate::mcp_servers::upsert(&path, &fixture_server("Fixture", &fixture, &[])).unwrap();
        let broken =
            crate::mcp_servers::upsert(&path, &fixture_server("Broken", &fixture, &["crash"]))
                .unwrap();
        let off = crate::mcp_servers::upsert(&path, &fixture_server("Off", &fixture, &[])).unwrap();
        crate::mcp_servers::set_enabled(&path, &off.id, false).unwrap();

        let mut registry = build_builtin_registry();
        let built_ins: Vec<String> = registry.names().iter().map(|n| n.to_string()).collect();
        register_mcps(
            &mut registry,
            BTreeMap::new(),
            crate::mcp_servers::enabled_configs(&path),
            dir.path(),
            None,
        )
        .await;
        let names = registry.names();
        assert!(names.contains(&"fixture__echo"), "{names:?}");
        assert!(
            !names.iter().any(|n| n.starts_with("broken__")),
            "{names:?}"
        );
        assert!(!names.iter().any(|n| n.starts_with("off__")), "{names:?}");
        for name in &built_ins {
            assert!(names.contains(&name.as_str()), "built-in {name} kept");
        }

        // The Settings test lists the server's own names, or says why not.
        let tools = crate::mcp_servers::probe(&path, &good, None).await.unwrap();
        assert!(tools.iter().any(|t| t == "echo"), "{tools:?}");
        let why = crate::mcp_servers::probe(&path, &broken, None)
            .await
            .unwrap_err();
        assert!(why.contains("exited right away"), "{why}");
    }

    // ---- Real third-party MCP servers (network, npx). Run by hand:
    //   cargo test -p keel-harness real_mcp -- --ignored --test-threads=1 --nocapture
    // They use a temp credential store (KEEL_CREDENTIALS), never the app's.
    // HTTP needs `npx -y @modelcontextprotocol/server-everything streamableHttp`
    // on :3001 (override with KEEL_REAL_MCP_HTTP) and, for the public one, internet.

    fn real_spec(cwd: &Path) -> SessionSpec {
        SessionSpec {
            cwd: cwd.to_path_buf(),
            model: ModelId("xai/grok-4.7".to_string()),
            reasoning: None,
            resume: None,
            initial_text: String::new(),
            chat_context: None,
            sidechat_context: None,
            available_bots: None,
            team_bots: Vec::new(),
            team_dispatch: None,
            attachments: Vec::new(),
            report_session: None,
            report_acp_session: None,
            report_acp_card: None,
            report_usage: None,
            data_dir: None,
            browser_sock: None,
            browser_chat: None,
            chat_id: None,
            permission: PermissionMode::FullAccess,
            plan_mode: false,
            project: None,
            longer_cache: false,
            keep_cache_warm: false,
            idle_eviction_timeout_secs: None,
            scratch: false,
            allow_external_paths: false,
            bot: None,
            direct_teammate: false,
            bot_creator: false,
        }
    }

    /// A temp credential store the harness's own `credential_store()` finds.
    fn real_store(label: &str) -> TmpDir {
        let dir = TmpDir::new(label);
        // SAFETY: --test-threads=1, set before any harness call.
        unsafe {
            std::env::set_var(
                keel_llm_route::CREDENTIALS_ENV,
                dir.path().join("credentials.json"),
            );
        }
        dir
    }

    fn real_stdio(name: &str, args: &[&str]) -> McpServer {
        McpServer {
            id: String::new(),
            name: name.to_string(),
            transport: crate::McpTransport::Stdio {
                command: "npx".to_string(),
                args: args.iter().map(|a| a.to_string()).collect(),
                env: BTreeMap::new(),
            },
            enabled: true,
            startup_timeout_ms: Some(60_000),
            tools: None,
        }
    }

    fn real_http(name: &str, url: &str, timeout_ms: u64) -> McpServer {
        McpServer {
            id: String::new(),
            name: name.to_string(),
            transport: crate::McpTransport::Http {
                url: url.to_string(),
                headers: BTreeMap::new(),
            },
            enabled: true,
            startup_timeout_ms: Some(timeout_ms),
            tools: None,
        }
    }

    /// Save, probe, then build a registry through `connect_keel_mcps` (the
    /// run-time path) and call `call` with `args` end to end.
    async fn real_round_trip(server: McpServer, call: &str, args: Value, want: &str) {
        let tmp = real_store("real");
        let harness = KeelHarness::keel();
        let started = std::time::Instant::now();
        let tools = harness.probe_mcp_server(&server).await.expect("probe");
        eprintln!(
            "probe: {} tools in {:?}: {tools:?}",
            tools.len(),
            started.elapsed()
        );
        assert!(tools.iter().any(|t| t == call), "{tools:?}");

        let saved = harness.save_mcp_server(&server).await.expect("save");
        let listed = harness.mcp_servers().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0], saved);

        let started = std::time::Instant::now();
        let mut registry = build_builtin_registry();
        connect_keel_mcps(&mut registry, &real_spec(tmp.path())).await;
        eprintln!("connect_keel_mcps: {:?}", started.elapsed());
        let name = format!("{}__{call}", saved.id);
        let registered: Vec<&str> = registry
            .names()
            .into_iter()
            .filter(|n| n.starts_with(&format!("{}__", saved.id)))
            .collect();
        eprintln!(
            "registered {} tools, e.g. {:?}",
            registered.len(),
            &registered[..registered.len().min(5)]
        );
        assert!(registered.len() >= tools.len().min(1), "{registered:?}");
        let tool = registry
            .get(&name)
            .unwrap_or_else(|| panic!("{name} registered"));
        let context = keel_tools::ToolContext {
            workspace: keel_tools::Workspace::open(tmp.path()).unwrap(),
            cancel: tokio_util::sync::CancellationToken::new(),
            limits: keel_tools::tool::ToolLimits::default(),
            session_state: None,
            sandbox: false,
            plan_mode: false,
        };
        let mut args = args;
        args["label"] = "Calling a real MCP tool".into();
        let started = std::time::Instant::now();
        let outcome = tool.execute(args, &context).await;
        eprintln!(
            "call {name}: {:?} error={} text={:?}",
            started.elapsed(),
            outcome.is_error,
            outcome.text
        );
        assert!(!outcome.is_error, "{}", outcome.text);
        assert!(outcome.text.contains(want), "{}", outcome.text);
    }

    #[tokio::test]
    #[ignore = "real: needs npx and the network"]
    async fn real_mcp_stdio_server_everything_probe_register_and_call() {
        real_round_trip(
            real_stdio(
                "Everything",
                &["-y", "@modelcontextprotocol/server-everything"],
            ),
            "echo",
            json!({"message": "hello from keel"}),
            "hello from keel",
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "real: needs a local server-everything streamableHttp on :3001"]
    async fn real_mcp_http_local_server_everything_probe_register_and_call() {
        let url = std::env::var("KEEL_REAL_MCP_HTTP")
            .unwrap_or_else(|_| "http://localhost:3001/mcp".to_string());
        real_round_trip(
            real_http("Everything HTTP", &url, 15_000),
            "echo",
            json!({"message": "hello over http"}),
            "hello over http",
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "real: needs internet (mcp.deepwiki.com)"]
    async fn real_mcp_http_deepwiki_probe_and_register() {
        let tmp = real_store("deep");
        let harness = KeelHarness::keel();
        let server = real_http("DeepWiki", "https://mcp.deepwiki.com/mcp", 20_000);
        let started = std::time::Instant::now();
        let tools = harness.probe_mcp_server(&server).await.expect("probe");
        eprintln!(
            "deepwiki probe: {} tools in {:?}: {tools:?}",
            tools.len(),
            started.elapsed()
        );
        assert!(
            tools.iter().any(|t| t == "read_wiki_structure"),
            "{tools:?}"
        );
        let saved = harness.save_mcp_server(&server).await.unwrap();
        let mut registry = build_builtin_registry();
        connect_keel_mcps(&mut registry, &real_spec(tmp.path())).await;
        assert!(
            registry
                .get(&format!("{}__read_wiki_structure", saved.id))
                .is_some()
        );
        let tool = registry
            .get(&format!("{}__read_wiki_structure", saved.id))
            .unwrap();
        let context = keel_tools::ToolContext {
            workspace: keel_tools::Workspace::open(tmp.path()).unwrap(),
            cancel: tokio_util::sync::CancellationToken::new(),
            limits: keel_tools::tool::ToolLimits::default(),
            session_state: None,
            sandbox: false,
            plan_mode: false,
        };
        let outcome = tool
            .execute(
                json!({"repoName": "modelcontextprotocol/servers", "label": "Reading a wiki"}),
                &context,
            )
            .await;
        eprintln!(
            "deepwiki call error={} text={:.200}",
            outcome.is_error, outcome.text
        );
        assert!(!outcome.is_error, "{}", outcome.text);
    }

    #[tokio::test]
    #[ignore = "real: timing and messages; some cases use the network"]
    async fn real_mcp_error_cases_say_why_and_stay_inside_the_timeout() {
        let _tmp = real_store("errs");
        let harness = KeelHarness::keel();
        let cases = [
            (
                "bad command",
                real_stdio("Nope", &[]),
                "no-such-mcp-binary-xyz",
            ),
            (
                "exits at once",
                real_stdio("Quits", &["-e", "process.exit(3)"]),
                "node",
            ),
            (
                "closed port",
                real_http("Closed", "http://127.0.0.1:9/mcp", 5_000),
                "",
            ),
            (
                "unknown host",
                real_http("NoHost", "https://no-such-host.invalid/mcp", 5_000),
                "",
            ),
            (
                "not an MCP server",
                real_http("Html", "https://example.com/", 8_000),
                "",
            ),
            (
                "silent server",
                real_stdio("Silent", &["-e", "setTimeout(()=>{},60000)"]),
                "",
            ),
        ];
        for (label, mut server, command) in cases {
            if let crate::McpTransport::Stdio {
                command: c, args, ..
            } = &mut server.transport
            {
                *c = match label {
                    "bad command" => command.to_string(),
                    _ => "node".to_string(),
                };
                if label == "bad command" {
                    args.clear();
                }
            }
            if label == "silent server" {
                server.startup_timeout_ms = Some(3_000);
            }
            let started = std::time::Instant::now();
            let result = harness.probe_mcp_server(&server).await;
            let took = started.elapsed();
            eprintln!("{label}: {took:?} -> {result:?}");
            let why = result.expect_err(label).to_string();
            assert!(
                !why.is_empty() && why.lines().count() <= 2,
                "{label}: {why}"
            );
            assert!(took < Duration::from_secs(35), "{label} took {took:?}");
        }
        // Bad URLs are refused before anything starts.
        for url in [
            "not a url",
            "ftp://x.test/mcp",
            "https://user:pw@x.test/mcp",
            "http://",
        ] {
            let err = harness
                .probe_mcp_server(&real_http("U", url, 5_000))
                .await
                .unwrap_err()
                .to_string();
            eprintln!("bad url {url:?}: {err}");
            assert!(!err.contains("pw@"), "{err}");
        }
    }

    #[tokio::test]
    #[ignore = "real: run with PATH=/usr/bin:/bin to model a Finder launch"]
    async fn real_mcp_minimal_path_finds_npx_through_the_login_shell() {
        let path = std::env::var("PATH").unwrap_or_default();
        eprintln!("PATH in this process: {path}");
        assert!(
            !path.contains("pnpm") && !path.contains("homebrew"),
            "start with PATH=/usr/bin:/bin"
        );
        assert!(
            !std::env::split_paths(&path).any(|d| d.join("npx").exists()),
            "npx must not be on the bare PATH"
        );
        let _tmp = real_store("minp");
        let started = std::time::Instant::now();
        let tools = KeelHarness::keel()
            .probe_mcp_server(&real_stdio(
                "Everything",
                &["-y", "@modelcontextprotocol/server-everything"],
            ))
            .await
            .expect("probe with a bare PATH");
        eprintln!(
            "bare-PATH probe: {} tools in {:?}",
            tools.len(),
            started.elapsed()
        );
        assert!(tools.iter().any(|t| t == "echo"));
    }

    #[test]
    fn bot_create_tool_exposes_optional_closed_portrait_recipe() {
        let spec = BotCreateTool::new(PathBuf::new()).spec();
        assert_eq!(
            spec.input_schema["required"],
            json!(["label", "name", "tagline", "system_prompt", "anti_jobs"])
        );
        let recipe = &spec.input_schema["properties"]["portrait"];
        assert_eq!(recipe["additionalProperties"], false);
        let properties = recipe["properties"].as_object().expect("recipe fields");
        let required = recipe["required"].as_array().expect("required recipe fields");
        assert_eq!(properties.len(), 9);
        assert_eq!(required.len(), properties.len());
        for field in required {
            let property = &properties[field.as_str().expect("recipe field name")];
            assert_eq!(property["type"], "string");
            assert!(property["enum"].as_array().is_some_and(|v| v.len() >= 3));
        }
        assert_eq!(properties["hair"]["enum"], json!(["coils", "sweep", "crop", "bob", "waves", "bun", "pixie"]));
    }

    #[test]
    fn teammate_drafting_precedes_the_real_label_without_leaking_input() {
        let mut labels = LabelStream::default();
        assert!(labels.on_delta(0, "c1", r#"{"content":"<sv"#).is_none());
        assert!(labels.drafting(0).is_none());
        assert!(labels.on_delta(0, "c1", r#"g>private draft</svg>","#).is_none());
        assert!(matches!(labels.drafting(0), Some(AgentEvent::ToolLabel { label, .. })
            if label == "Drafting the SVG"));
        assert!(labels.drafting(0).is_none());
        assert!(matches!(labels.on_delta(0, "c1", r#""label":"Adding coastal details"}"#),
            Some(AgentEvent::ToolLabel { label, .. }) if label == "Adding coastal details"));
        assert!(labels.drafting(0).is_none());
    }

    #[test]
    fn label_stream_emits_once_and_strips_commands() {
        let mut labels = LabelStream::default();
        assert!(labels.on_delta(0, "c1", "{\"label\": \"Reading ").is_none());
        let ev = labels
            .on_delta(0, "c1", "config file\"}")
            .expect("label emits when closed");
        match ev {
            AgentEvent::ToolLabel { tool_id, label, .. } => {
                assert_eq!(tool_id, "c1");
                assert_eq!(label, "Reading config file");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(labels.emit_if_new("c1", "Other".into()).is_none());
    }

    #[test]
    fn labelled_tool_adds_label_to_schema_and_strips_before_execute() {
        struct Echo;
        impl Tool for Echo {
            fn name(&self) -> &str {
                "echo"
            }
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: "echo".into(),
                    description: "echo".into(),
                    input_schema: json!({
                        "type": "object",
                        "properties": { "x": { "type": "string" } }
                    }),
                }
            }
            fn execute<'a>(&'a self, args: Value, _ctx: &'a ToolContext) -> ToolFuture<'a> {
                Box::pin(async move { ToolOutcome::ok(args.to_string()) })
            }
        }
        let wrapped = LabelledTool(Echo);
        let labelled = json!({"x":"ok", "label":"Testing"});
        assert_eq!(Echo.effect_arguments(labelled.clone()), labelled);
        assert_eq!(wrapped.effect_arguments(labelled), json!({"x":"ok"}));
        let spec = wrapped.spec();
        assert!(spec.input_schema["properties"].get("label").is_some());
        assert!(
            spec.input_schema["required"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("label")))
        );

        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = TmpDir::new("labelled");
        let ctx = ToolContext {
            workspace: Workspace::open(dir.path()).unwrap(),
            cancel: CancellationToken::new(),
            limits: Default::default(),
            session_state: None,
            sandbox: false,
            plan_mode: false,
        };
        let out = rt.block_on(wrapped.execute(json!({"x": "ok", "label": "Testing"}), &ctx));
        assert_eq!(out.text, r#"{"x":"ok"}"#);
    }

    #[tokio::test]
    async fn catalog_models_and_reasoning_levels_resolve() {
        let harness = KeelHarness::keel();
        assert!(harness.installed());
        assert_eq!(harness.id(), HarnessId::Keel);
        assert!(harness.has_one_shot(&ModelId("anthropic/claude-opus-5-5".into())));

        let loaded = load_catalog();
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        let issues = loaded.catalog.validate();
        assert!(issues.is_empty(), "{issues:?}");

        let dir = TmpDir::new("models");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        store.set("anthropic", "sk-ant-test").unwrap();
        store.set("openai", "sk-openai-test").unwrap();
        store.set("grok", "xai-test").unwrap();

        let models = list_models_for_with(&loaded.catalog, Some(&store), &|_| None);
        assert_eq!(models[0].id.0, "anthropic/claude-opus-5-5");
        assert_eq!(models[0].name, "Claude Opus 5.5");
        assert!(
            models
                .iter()
                .any(|m| m.id.0 == "anthropic/claude-sonnet-4-5" && m.name == "Claude Sonnet 4.5")
        );
        assert!(
            models
                .iter()
                .any(|m| m.id.0 == "openai/gpt-6.2-astra" && m.name == "GPT-6.2 Astra")
        );
        assert!(
            models
                .iter()
                .any(|m| m.id.0 == "openai/gpt-4.1" && m.name == "GPT-4.1")
        );
        assert!(
            models
                .iter()
                .any(|m| m.id.0 == "xai/grok-4.7" && m.name == "Grok 4.7")
        );
        // Unconnected providers stay out of the model list.
        assert!(!models.iter().any(|m| m.id.0.starts_with("opencode/")));
        assert!(!models.iter().any(|m| m.id.0.starts_with("commandcode/")));
        assert!(!models.iter().any(|m| m.id.0.starts_with("minimax/")));

        async fn levels_of(harness: &KeelHarness, model: &str) -> Vec<String> {
            harness
                .reasoning_levels(&ModelId(model.into()))
                .await
                .expect("levels")
                .into_iter()
                .map(|l| l.0)
                .collect()
        }

        assert_eq!(
            levels_of(&harness, "anthropic/claude-opus-5-5").await,
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert!(
            levels_of(&harness, "commandcode/claude-haiku-4-5-20251001")
                .await
                .is_empty()
        );
        assert_eq!(
            levels_of(&harness, "openai/gpt-5.2").await,
            ["none", "low", "medium", "high", "xhigh"]
        );
        assert!(levels_of(&harness, "openai/gpt-4.1").await.is_empty());

        // Aliased xai/grok-4.7, 4.5, 4.3 and legacy grok-4 resolve through grok.
        assert_eq!(
            levels_of(&harness, "xai/grok-4.7").await,
            ["low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            levels_of(&harness, "xai/grok-4.5").await,
            ["low", "medium", "high"]
        );
        assert_eq!(
            levels_of(&harness, "xai/grok-4.3").await,
            ["none", "low", "medium", "high"]
        );
        assert!(!levels_of(&harness, "xai/grok-4").await.is_empty());
    }

    #[test]
    fn legacy_auth_json_migrates_into_credential_store_once() {
        let dir = TmpDir::new("authmig");
        fs::write(
            dir.path().join("auth.json"),
            serde_json::to_string(&json!({
                "xai": {
                    "type": "oauth",
                    "access": "xai-access",
                    "refresh": "xai-refresh",
                    "expires": 1_800_000_000_000u64
                },
                "anthropic": {
                    "type": "oauth",
                    "access": "ant-access",
                    "refresh": "ant-refresh",
                    "expires": 1_800_000_000_000u64
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let store = credential_store_in(Some(dir.path())).expect("store");
        let xai = store.get_oauth("grok").unwrap().expect("grok oauth");
        assert_eq!(xai.access_token, "xai-access");
        assert_eq!(xai.refresh_token.as_deref(), Some("xai-refresh"));
        assert_eq!(xai.expires_at, Some(1_800_000_000));
        assert_eq!(xai.client_id.as_deref(), Some(GROK_DEFAULT_CLIENT_ID));
        assert_eq!(xai.token_url.as_deref(), Some(GROK_TOKEN_URL));

        let ant = store
            .get_oauth("anthropic")
            .unwrap()
            .expect("anthropic oauth");
        assert_eq!(ant.access_token, "ant-access");
        assert_eq!(ant.refresh_token.as_deref(), Some("ant-refresh"));
        assert_eq!(ant.expires_at, Some(1_800_000_000));
        assert_eq!(ant.client_id.as_deref(), Some(ANTHROPIC_OAUTH_CLIENT_ID));

        let catalog = load_catalog().catalog;
        let models = list_models_for_with(&catalog, Some(&store), &|_| None);
        assert!(models.iter().any(|m| m.id.0 == "anthropic/claude-opus-5-5"));
        assert!(models.iter().any(|m| m.id.0 == "xai/grok-4.7"));
        assert!(!models.iter().any(|m| m.id.0.starts_with("openai/")));

        // Subsequent updates in credentials.json are not overwritten by auth.json.
        store.set("anthropic", "sk-ant-explicit").unwrap();
        let reloaded = credential_store_in(Some(dir.path())).expect("store");
        assert_eq!(
            reloaded.get("anthropic").unwrap().as_deref(),
            Some("sk-ant-explicit")
        );
    }

    #[tokio::test]
    async fn live_permission_changes_apply_to_future_checks() {
        use std::time::Duration;

        let (control, inbound) = mpsc::unbounded_channel();
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let (gate, permission_rx) = PermissionGate::ask();
        let user_q_rx = mpsc::channel::<UserQuestionRequest>(4).1;
        let cancel = CancellationToken::new();
        let router = tokio::spawn(control_router(
            inbound,
            permission_rx,
            user_q_rx,
            cancel.clone(),
            Arc::default(),
            events,
            PermissionMode::FullAccess,
            false,
            None,
            Arc::default(),
        ));
        let check = || {
            let gate = gate.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move { gate.check("bash", "Check", &Value::Null, &cancel).await })
        };
        let wait = Duration::from_secs(2);
        assert_eq!(
            tokio::time::timeout(wait, check()).await.unwrap().unwrap(),
            PermissionDecision::Allow
        );

        control
            .send(ControlMsg::SetPermission(PermissionMode::Ask))
            .unwrap();
        let pending = check();
        let Some(Ok(AgentEvent::Question { questions, .. })) =
            tokio::time::timeout(wait, event_rx.recv()).await.unwrap()
        else {
            panic!("the next tool should ask for permission");
        };
        control
            .send(ControlMsg::SetPermission(PermissionMode::FullAccess))
            .unwrap();
        assert_eq!(
            tokio::time::timeout(wait, check()).await.unwrap().unwrap(),
            PermissionDecision::Allow
        );
        assert!(!pending.is_finished());
        let question = &questions[0];
        control
            .send(ControlMsg::Answer {
                answers: vec![keel_proto::UserInputAnswer {
                    question_id: question.id.clone(),
                    kind: question.kind,
                    value: "no".into(),
                }],
            })
            .unwrap();
        assert!(matches!(
            tokio::time::timeout(wait, pending).await.unwrap().unwrap(),
            PermissionDecision::Deny { .. }
        ));

        drop(gate);
        drop(control);
        tokio::time::timeout(wait, router).await.unwrap().unwrap();
    }

    #[test]
    fn auto_permission_honors_modes_and_scratch() {
        let dir = TmpDir::new("perm");
        let make_req = |tool: &str, args: Value| {
            let (tx, _rx) = oneshot::channel();
            PermissionRequest {
                tool: tool.to_string(),
                summary: tool.to_string(),
                arguments: args,
                responder: tx,
            }
        };

        // Plan mode allows read-only & UI tools, denies edits.
        let req_edit = make_req("edit", json!({"path": "a.rs"}));
        assert!(matches!(
            auto_permission(&req_edit, PermissionMode::FullAccess, true, None),
            Some(PermissionDecision::Deny { .. })
        ));
        let req_read = make_req("read", json!({"path": "a.rs"}));
        assert_eq!(
            auto_permission(&req_read, PermissionMode::Ask, true, None),
            Some(PermissionDecision::Allow)
        );
        let req_ui = make_req("mcp__keel-ui__show_plan", json!({}));
        assert_eq!(
            auto_permission(&req_ui, PermissionMode::Ask, true, None),
            Some(PermissionDecision::Allow)
        );
        let req_view = make_req("view_image", json!({"path": "a.png"}));
        assert_eq!(
            auto_permission(&req_view, PermissionMode::Ask, true, None),
            Some(PermissionDecision::Allow)
        );

        // The direct native permission hook also gates real Browser calls.
        let asks = |tool: &str, args: Value| {
            auto_permission(&make_req(tool, args), PermissionMode::FullAccess, true, None)
        };
        assert_eq!(
            asks("keel-browser__browser_snapshot", json!({})),
            Some(PermissionDecision::Allow)
        );
        for (tool, args) in [
            ("keel-browser__browser_console", json!({"clear":true})),
            ("keel-browser__browser_open_pane", json!({})),
            ("other__browser_snapshot", json!({})),
            ("other__show_plan", json!({})),
            ("other__skill", json!({})),
            ("other__bash", json!({})),
        ] {
            assert!(matches!(asks(tool, args), Some(PermissionDecision::Deny { .. })), "{tool}");
        }

        // Ask mode requires prompting for edits and bash, auto-allows reads and memory_write.
        assert!(auto_permission(&req_edit, PermissionMode::Ask, false, None).is_none());
        let req_bash = make_req("bash", json!({"command": "ls"}));
        assert!(auto_permission(&req_bash, PermissionMode::Ask, false, None).is_none());
        let req_mem = make_req("memory_write", json!({}));
        assert_eq!(
            auto_permission(&req_mem, PermissionMode::Ask, false, None),
            Some(PermissionDecision::Allow)
        );
        for bot_tool in ["bot_note", "bot_recall", "bot_zoom", "bot_forget"] {
            let req_bot = make_req(bot_tool, json!({}));
            assert_eq!(
                auto_permission(&req_bot, PermissionMode::Ask, false, None),
                Some(PermissionDecision::Allow)
            );
        }
        for web_tool in ["web_search", "web_fetch"] {
            let req_web = make_req(web_tool, json!({}));
            assert_eq!(
                auto_permission(&req_web, PermissionMode::Ask, false, None),
                Some(PermissionDecision::Allow)
            );
            assert_eq!(
                auto_permission(&req_web, PermissionMode::Ask, true, None),
                Some(PermissionDecision::Allow)
            );
        }

        // AutoEdit allows edits, asks for bash.
        assert_eq!(
            auto_permission(&req_edit, PermissionMode::AutoEdit, false, None),
            Some(PermissionDecision::Allow)
        );
        assert!(auto_permission(&req_bash, PermissionMode::AutoEdit, false, None).is_none());

        // Scratch allows writes inside scratch dir, asks outside.
        let req_inside = make_req("write", json!({"path": "note.md"}));
        assert_eq!(
            auto_permission(&req_inside, PermissionMode::Ask, false, Some(dir.path())),
            Some(PermissionDecision::Allow)
        );
        let req_outside = make_req("write", json!({"path": "../escape.md"}));
        assert!(
            auto_permission(&req_outside, PermissionMode::Ask, false, Some(dir.path())).is_none()
        );
    }

    #[test]
    fn builtin_document_skills_are_discovered_in_scratch_and_project_chats() {
        let dir = TmpDir::new("skil");
        let data = dir.path().join("data");
        let project = dir.path().join("project");
        fs::create_dir_all(&project).unwrap();
        crate::builtin_skills::ensure_builtin_skills(&data);

        let scratch = discover_skills(&project, Some(&data), true);
        for skill in crate::builtin_skills::DOCUMENT_SKILLS {
            assert!(scratch.get(skill.name).is_some(), "{}", skill.name);
        }
        assert!(scratch.get("indonesian-natural").is_some());
        let native_design = crate::builtin_skills::DESIGN_FRAMES_SKILL_NAME;
        assert!(scratch.get(native_design).is_some());

        let project_skill = project.join(".agents/skills/keel-docx/SKILL.md");
        fs::create_dir_all(project_skill.parent().unwrap()).unwrap();
        fs::write(
            &project_skill,
            "---\nname: keel-docx\ndescription: Project copy\n---\n",
        )
        .unwrap();
        let with_project = discover_skills(&project, Some(&data), false);
        assert!(with_project.get(native_design).is_some());
        assert_eq!(
            with_project.get("keel-docx").unwrap().description,
            "Project copy"
        );
    }

    #[test]
    fn normalize_skill_invocation_rewrites_slash_skill_prefix() {
        assert_eq!(
            normalize_skill_invocation("/skill:indonesian-natural halo"),
            "Invoke the `skill` tool with `skill: \"indonesian-natural\"` and follow its instructions.\n\nhalo"
        );
        assert_eq!(
            normalize_skill_invocation("  /skill:review"),
            "Invoke the `skill` tool with `skill: \"review\"` and follow its instructions."
        );
        assert_eq!(normalize_skill_invocation("hello world"), "hello world");
    }

    #[tokio::test]
    async fn engine_ipc_call_speaks_framed_hello_and_method() {
        let dir = TmpDir::new("ipc");
        let sock_path = dir.path().join("keel.sock");
        fs::write(dir.path().join("ipc.token"), "secret-tok\n").unwrap();

        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            for _ in 0..2 {
                let mut head = [0u8; 4];
                stream.read_exact(&mut head).await.unwrap();
                let len = u32::from_be_bytes(head) as usize;
                let mut buf = vec![0u8; len];
                stream.read_exact(&mut buf).await.unwrap();
                let msg: Value = serde_json::from_slice(&buf).unwrap();
                let reply = if msg["id"] == "h" {
                    assert_eq!(msg["params"]["token"], "secret-tok");
                    assert_eq!(msg["params"]["proto"], MEMORY_PROTO);
                    json!({"id": "h", "result": {"proto": 1}})
                } else {
                    assert_eq!(msg["method"], "memory_prompt");
                    json!({"id": "m", "result": {"text": "Keel notes"}})
                };
                let body = serde_json::to_vec(&reply).unwrap();
                stream
                    .write_all(&(body.len() as u32).to_be_bytes())
                    .await
                    .unwrap();
                stream.write_all(&body).await.unwrap();
                stream.flush().await.unwrap();
            }
        });

        let text = fetch_memory_prompt(dir.path(), dir.path()).await;
        assert_eq!(text, "Keel notes");
        server.await.unwrap();
    }

    #[test]
    fn custom_base_url_normalizes_scheme_host_and_tails() {
        assert_eq!(
            normalize_custom_base("  HTTP://LocalHost:11434/v1/ ").unwrap(),
            "http://localhost:11434/v1"
        );
        assert_eq!(
            normalize_custom_base("https://api.example.com/v1/models").unwrap(),
            "https://api.example.com/v1"
        );
        assert_eq!(
            normalize_custom_base("https://api.example.com/openai/v1/chat/completions?x=1")
                .unwrap(),
            "https://api.example.com/openai/v1"
        );
        assert_eq!(
            normalize_custom_base("http://127.0.0.1:8080").unwrap(),
            "http://127.0.0.1:8080"
        );
        for bad in [
            "",
            "localhost:11434",
            "ftp://host",
            "https://",
            "https://user:pw@host/v1",
            "https://ho st/v1",
        ] {
            assert!(
                normalize_custom_base(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn custom_probe_tries_v1_only_when_missing() {
        let openai = CustomProtocol::OpenAi;
        assert_eq!(
            custom_probe_bases("http://localhost:1234", openai),
            vec![
                "http://localhost:1234".to_string(),
                "http://localhost:1234/v1".to_string()
            ]
        );
        assert_eq!(
            custom_probe_bases("http://localhost:1234/v1", openai),
            vec!["http://localhost:1234/v1".to_string()]
        );
        assert_eq!(
            custom_origin("https://api.example.com/openai/v1"),
            "https://api.example.com"
        );
        assert_eq!(custom_origin("http://h:1"), "http://h:1");
    }

    #[test]
    fn anthropic_probe_asks_v1_models_with_x_api_key() {
        let anthropic = CustomProtocol::Anthropic;
        assert_eq!(
            custom_probe_bases("https://gw.example.com", anthropic),
            vec![
                "https://gw.example.com/v1".to_string(),
                "https://gw.example.com".to_string()
            ]
        );
        assert_eq!(
            custom_probe_bases("https://api.anthropic.com/v1", anthropic),
            vec!["https://api.anthropic.com/v1".to_string()]
        );
        assert_eq!(
            custom_models_url("https://api.anthropic.com/v1", anthropic),
            "https://api.anthropic.com/v1/models?limit=1000"
        );
        assert_eq!(
            custom_models_url("http://localhost:1234/v1", CustomProtocol::OpenAi),
            "http://localhost:1234/v1/models"
        );

        let header = |headers: &[(String, String)], name: &str| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        let a = custom_probe_headers(anthropic, Some("sk-ant-test"));
        assert_eq!(header(&a, "x-api-key").as_deref(), Some("sk-ant-test"));
        assert_eq!(
            header(&a, "anthropic-version").as_deref(),
            Some("2023-06-01")
        );
        assert!(header(&a, "authorization").is_none());
        let a = custom_probe_headers(anthropic, None);
        assert!(header(&a, "x-api-key").is_none());
        assert_eq!(
            header(&a, "anthropic-version").as_deref(),
            Some("2023-06-01")
        );

        let o = custom_probe_headers(CustomProtocol::OpenAi, Some("sk-test"));
        assert_eq!(
            header(&o, "authorization").as_deref(),
            Some("Bearer sk-test")
        );
        assert!(header(&o, "x-api-key").is_none());
        assert!(header(&o, "anthropic-version").is_none());

        // Anthropic's list shape is OpenAI's `data[].id`, plus display names
        // and paging fields that are ignored.
        let body = r#"{"data":[
            {"type":"model","id":"claude-sonnet-4-5","display_name":"Claude Sonnet 4.5"},
            {"type":"model","id":"claude-haiku-4-5","display_name":"Claude Haiku 4.5"}
        ],"has_more":false,"first_id":"claude-sonnet-4-5","last_id":"claude-haiku-4-5"}"#;
        assert_eq!(
            parse_custom_model_ids(body).unwrap(),
            vec![
                "claude-sonnet-4-5".to_string(),
                "claude-haiku-4-5".to_string()
            ]
        );
    }

    #[test]
    fn custom_protocol_parses_defaults_and_old_files_stay_openai() {
        assert_eq!(CustomProtocol::parse(None), Ok(CustomProtocol::OpenAi));
        assert_eq!(CustomProtocol::parse(Some(" ")), Ok(CustomProtocol::OpenAi));
        assert_eq!(
            CustomProtocol::parse(Some("openai")),
            Ok(CustomProtocol::OpenAi)
        );
        assert_eq!(
            CustomProtocol::parse(Some("anthropic")),
            Ok(CustomProtocol::Anthropic)
        );
        assert!(CustomProtocol::parse(Some("gemini")).is_err());
        assert_eq!(CustomProtocol::Anthropic.as_str(), "anthropic");

        // A v1 custom-endpoint.json written before `protocol` existed.
        let old = r#"{"base_url":"http://localhost:1234/v1","name":"LM Studio","models":["qwen"]}"#;
        let loaded: CustomEndpoint = serde_json::from_str(old).unwrap();
        assert_eq!(loaded.protocol, CustomProtocol::OpenAi);
        let again = serde_json::to_string(&loaded).unwrap();
        assert!(again.contains(r#""protocol":"openai""#));
    }

    #[test]
    fn custom_endpoint_label_is_name_then_host_then_custom() {
        let endpoint = |base: &str, name: Option<&str>| CustomEndpoint {
            base_url: base.into(),
            name: name.map(String::from),
            ..Default::default()
        };
        assert_eq!(
            endpoint("http://localhost:1234/v1", Some(" LM Studio ")).label(),
            "LM Studio"
        );
        assert_eq!(
            endpoint("http://localhost:1234/v1", None).label(),
            "localhost"
        );
        assert_eq!(
            endpoint("https://api.example.com/openai/v1", Some("  ")).label(),
            "api.example.com"
        );
        assert_eq!(endpoint("", None).label(), "Custom");
        assert_eq!(endpoint("not a url", None).label(), "Custom");
    }

    #[test]
    fn custom_probe_reads_openai_model_lists() {
        let body = r#"{"object":"list","data":[
            {"id":"llama-3.1-8b","object":"model"},
            {"id":"qwen2.5-coder"},
            {"id":"llama-3.1-8b"},
            {"id":"  "}
        ]}"#;
        assert_eq!(
            parse_custom_model_ids(body).unwrap(),
            vec!["llama-3.1-8b".to_string(), "qwen2.5-coder".to_string()]
        );
        assert_eq!(
            parse_custom_model_ids(r#"{"models":[{"name":"mistral"}]}"#).unwrap(),
            vec!["mistral".to_string()]
        );
        assert_eq!(
            parse_custom_model_ids(r#"["a","b"]"#).unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
        assert!(parse_custom_model_ids(r#"{"data":[]}"#).is_err());
        assert!(parse_custom_model_ids("<html>not json</html>").is_err());
        assert!(parse_custom_model_ids(r#"{"error":"nope"}"#).is_err());
    }

    fn saved_endpoint(
        name: &str,
        base: &str,
        protocol: CustomProtocol,
        models: &[&str],
    ) -> CustomEndpoint {
        CustomEndpoint {
            name: Some(name.into()),
            base_url: base.into(),
            protocol,
            models: models.iter().map(|m| m.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn custom_endpoint_ids_are_unique_slugs_of_the_name() {
        assert_eq!(custom_endpoint_id("  LM Studio ", &[]), "custom-lm-studio");
        assert_eq!(
            custom_endpoint_id("Ollama (box) v2!", &[]),
            "custom-ollama-box-v2"
        );
        assert_eq!(custom_endpoint_id("日本", &[]), "custom-endpoint");
        assert_eq!(
            custom_endpoint_id("LM Studio", &["custom-lm-studio"]),
            "custom-lm-studio-2"
        );
        assert_eq!(
            custom_endpoint_id("LM Studio", &["custom-lm-studio", "custom-lm-studio-2"]),
            "custom-lm-studio-3"
        );
        assert!(custom_endpoint_id(&"x".repeat(80), &[]).len() <= "custom-".len() + 32);
        assert!(valid_custom_id("custom-lm-studio-2"));
        for bad in [
            "custom",
            "custom-",
            "custom--x",
            "custom-X",
            "openai",
            "custom-a/b",
        ] {
            assert!(!valid_custom_id(bad), "{bad}");
        }
    }

    #[test]
    fn the_single_v1_endpoint_migrates_into_the_list_with_its_key() {
        let dir = TmpDir::new("custom-migrate");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        assert!(load_custom_endpoints(&store).is_empty());

        // What v1 wrote: one endpoint, no id, its key under `custom`.
        fs::write(
            legacy_custom_endpoint_path(&store),
            r#"{"base_url":"http://localhost:1234/v1","name":"LM Studio","models":["qwen"]}"#,
        )
        .unwrap();
        store.set("custom", "sk-local").unwrap();

        let endpoints = load_custom_endpoints(&store);
        assert_eq!(endpoints.len(), 1);
        let ep = &endpoints[0];
        assert_eq!(ep.id, "custom-lm-studio");
        assert_eq!(ep.name.as_deref(), Some("LM Studio"));
        assert_eq!(ep.protocol, CustomProtocol::OpenAi);
        assert_eq!(ep.models, vec!["qwen".to_string()]);
        assert_eq!(
            stored_key(&store, "custom-lm-studio").as_deref(),
            Some("sk-local")
        );
        assert!(stored_key(&store, "custom").is_none());
        assert!(!legacy_custom_endpoint_path(&store).exists());
        let raw = fs::read_to_string(custom_endpoints_path(&store)).unwrap();
        assert!(!raw.contains("sk-local"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(custom_endpoints_path(&store))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Loading again reads the list; nothing migrates twice.
        assert_eq!(load_custom_endpoints(&store), endpoints);

        // A v1 file with no name is named for its host.
        let dir = TmpDir::new("custom-migrate-host");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        fs::write(
            legacy_custom_endpoint_path(&store),
            r#"{"base_url":"https://gw.example.com/v1","protocol":"anthropic"}"#,
        )
        .unwrap();
        let endpoints = load_custom_endpoints(&store);
        assert_eq!(endpoints[0].id, "custom-gw-example-com");
        assert_eq!(endpoints[0].name.as_deref(), Some("gw.example.com"));
        assert_eq!(endpoints[0].protocol, CustomProtocol::Anthropic);
    }

    #[test]
    fn custom_endpoints_route_with_their_own_keys_and_protocols() {
        let dir = TmpDir::new("custom-multi");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        let catalog = Catalog::builtin().clone();
        let lm = upsert_custom_endpoint(
            &store,
            &catalog,
            None,
            &saved_endpoint(
                " LM Studio ",
                "HTTP://LocalHost:1234/v1/",
                CustomProtocol::OpenAi,
                &["qwen", " qwen ", "llama", ""],
            ),
            None,
        )
        .unwrap();
        let gw = upsert_custom_endpoint(
            &store,
            &catalog,
            None,
            &saved_endpoint(
                "Team gateway",
                "https://gw.example.com/v1",
                CustomProtocol::Anthropic,
                &["claude-sonnet-4-5"],
            ),
            Some("sk-ant-team"),
        )
        .unwrap();
        assert_eq!(lm.id, "custom-lm-studio");
        assert_eq!(lm.name.as_deref(), Some("LM Studio"));
        assert_eq!(lm.base_url, "http://localhost:1234/v1");
        assert_eq!(lm.models, vec!["qwen".to_string(), "llama".to_string()]);
        assert_eq!(gw.id, "custom-team-gateway");

        let endpoints = load_custom_endpoints(&store);
        assert_eq!(endpoints, vec![lm.clone(), gw.clone()]);
        let mut catalog = catalog;
        apply_custom_endpoints(&mut catalog, &endpoints);
        // The env-only template stays as it was.
        assert!(catalog.provider("custom").unwrap().base_url.is_empty());

        let (provider, model) = catalog.find("custom-lm-studio", "qwen").unwrap();
        assert_eq!(provider.name, "LM Studio");
        assert_eq!(provider.base_url_env, None);
        assert_eq!(model.protocol, ProtocolId::OpenAiChat);
        let route = build_route(provider, model).unwrap();
        assert_eq!(route.endpoint, "http://localhost:1234/v1/chat/completions");
        let resolver = KeelSecretResolver::new(store.clone());
        let resolved = route.auth.apply(&resolver).unwrap();
        assert!(!resolved.headers.iter().any(|(k, _)| k == "authorization"));

        let (provider, model) = catalog
            .find("custom-team-gateway", "claude-sonnet-4-5")
            .unwrap();
        assert_eq!(model.protocol, ProtocolId::AnthropicMessages);
        let route = build_route(provider, model).unwrap();
        assert_eq!(route.endpoint, "https://gw.example.com/v1/messages");
        let resolved = route.auth.apply(&resolver).unwrap();
        assert!(
            resolved
                .headers
                .iter()
                .any(|(k, v)| k == "x-api-key" && v == "sk-ant-team")
        );

        // A key for the first endpoint goes to it alone.
        store.set("custom-lm-studio", "sk-lm").unwrap();
        let resolver = KeelSecretResolver::new(store.clone());
        let (provider, model) = catalog.find("custom-lm-studio", "qwen").unwrap();
        let resolved = build_route(provider, model)
            .unwrap()
            .auth
            .apply(&resolver)
            .unwrap();
        assert!(
            resolved
                .headers
                .iter()
                .any(|(k, v)| k == "authorization" && v == "Bearer sk-lm")
        );

        // Both list (no key needed), each under its own id, no placeholder.
        let models = list_models_for_with(&catalog, Some(&store), &|_| None);
        let ids: Vec<&str> = models.iter().map(|m| m.id.0.as_str()).collect();
        for id in [
            "custom-lm-studio/qwen",
            "custom-lm-studio/llama",
            "custom-team-gateway/claude-sonnet-4-5",
        ] {
            assert!(ids.contains(&id), "{id} missing from {ids:?}");
        }
        assert!(!ids.iter().any(|id| id.ends_with("/default")));

        // A chat's v1 pick, `custom/<model>`, finds the migrated endpoint.
        let (provider, _) =
            resolve_model(&catalog, &resolver, Some(&store), "custom/qwen").unwrap();
        assert_eq!(provider.id, "custom-lm-studio");

        // The picker label for each comes from its own endpoint.
        assert_eq!(
            crate::custom_model_label("custom-lm-studio/qwen", &endpoints).as_deref(),
            Some("LM Studio")
        );
        assert_eq!(
            crate::custom_model_label("custom-team-gateway/claude-sonnet-4-5", &endpoints)
                .as_deref(),
            Some("Team gateway")
        );
        assert_eq!(
            crate::custom_model_label("openai/gpt-5.5", &endpoints),
            None
        );
        assert_eq!(
            crate::custom_model_label("custom/default", &endpoints),
            None
        );
    }

    #[test]
    fn custom_endpoint_names_are_unique_and_not_built_in() {
        let dir = TmpDir::new("custom-names");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        let catalog = Catalog::builtin().clone();
        let save = |name: &str| {
            upsert_custom_endpoint(
                &store,
                &catalog,
                None,
                &saved_endpoint(
                    name,
                    "http://localhost:1234/v1",
                    CustomProtocol::OpenAi,
                    &["m"],
                ),
                None,
            )
        };
        let first = save("LM Studio").unwrap();
        for bad in [
            "",
            "   ",
            "lm studio",
            "OpenAI",
            "anthropic",
            "xAI",
            "OpenCode",
            "Custom",
        ] {
            assert!(save(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(save(&"n".repeat(41)).is_err());
        assert!(save("Ollama").is_ok());
        assert_eq!(load_custom_endpoints(&store).len(), 2);

        // Renaming keeps the id; the old name is free again; a clash is not.
        let renamed = upsert_custom_endpoint(
            &store,
            &catalog,
            Some(&first.id),
            &saved_endpoint(
                "Studio",
                "http://localhost:1234/v1",
                CustomProtocol::OpenAi,
                &["m"],
            ),
            None,
        )
        .unwrap();
        assert_eq!(renamed.id, "custom-lm-studio");
        assert!(
            upsert_custom_endpoint(
                &store,
                &catalog,
                Some(&first.id),
                &saved_endpoint(
                    "ollama",
                    "http://localhost:1234/v1",
                    CustomProtocol::OpenAi,
                    &["m"]
                ),
                None,
            )
            .is_err()
        );
        // Saving under its own current name is fine.
        assert!(
            upsert_custom_endpoint(
                &store,
                &catalog,
                Some(&first.id),
                &saved_endpoint(
                    "Studio",
                    "http://localhost:1234/v1",
                    CustomProtocol::OpenAi,
                    &["m"]
                ),
                None,
            )
            .is_ok()
        );
        assert!(
            upsert_custom_endpoint(
                &store,
                &catalog,
                Some("custom-nope"),
                &saved_endpoint(
                    "Nope",
                    "http://localhost:1234/v1",
                    CustomProtocol::OpenAi,
                    &["m"]
                ),
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn custom_endpoint_keys_follow_their_host_and_go_with_the_endpoint() {
        let dir = TmpDir::new("custom-remove");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        let catalog = Catalog::builtin().clone();
        let a = upsert_custom_endpoint(
            &store,
            &catalog,
            None,
            &saved_endpoint(
                "A",
                "https://a.example.com/v1",
                CustomProtocol::OpenAi,
                &["m"],
            ),
            Some("sk-a"),
        )
        .unwrap();
        let b = upsert_custom_endpoint(
            &store,
            &catalog,
            None,
            &saved_endpoint(
                "B",
                "https://b.example.com/v1",
                CustomProtocol::OpenAi,
                &["m"],
            ),
            Some("sk-b"),
        )
        .unwrap();

        // The saved key is reused for its own host only.
        assert_eq!(
            saved_custom_key_for(&store, &a.id, "https://a.example.com/openai/v1").as_deref(),
            Some("sk-a")
        );
        assert!(saved_custom_key_for(&store, &a.id, "https://evil.example.com/v1").is_none());
        assert!(saved_custom_key_for(&store, "custom-nope", "https://a.example.com/v1").is_none());

        // Same host, no new key: kept. Another host, no new key: dropped.
        upsert_custom_endpoint(
            &store,
            &catalog,
            Some(&a.id),
            &saved_endpoint(
                "A",
                "https://a.example.com/v2",
                CustomProtocol::OpenAi,
                &["m"],
            ),
            None,
        )
        .unwrap();
        assert_eq!(stored_key(&store, &a.id).as_deref(), Some("sk-a"));
        upsert_custom_endpoint(
            &store,
            &catalog,
            Some(&a.id),
            &saved_endpoint(
                "A",
                "https://elsewhere.example.com/v1",
                CustomProtocol::OpenAi,
                &["m"],
            ),
            None,
        )
        .unwrap();
        assert!(stored_key(&store, &a.id).is_none());

        delete_custom_endpoint(&store, &b.id).unwrap();
        assert!(stored_key(&store, &b.id).is_none());
        let left: Vec<String> = load_custom_endpoints(&store)
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(left, vec![a.id.clone()]);
        assert!(delete_custom_endpoint(&store, &b.id).is_err());
    }

    #[test]
    fn a_malformed_endpoints_file_is_never_overwritten() {
        let dir = TmpDir::new("custom-bad");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        fs::write(custom_endpoints_path(&store), "{ not json").unwrap();
        assert!(load_custom_endpoints(&store).is_empty());
        assert!(
            upsert_custom_endpoint(
                &store,
                &Catalog::builtin().clone(),
                None,
                &saved_endpoint("A", "http://localhost:1/v1", CustomProtocol::OpenAi, &["m"]),
                None,
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(custom_endpoints_path(&store)).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn auth_status_reads_credential_store_and_reports_providers() {
        let dir = TmpDir::new("auth");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        store.set("commandcode", "cc-test").unwrap();
        let catalog = Catalog::builtin();
        let rows = build_auth_rows(catalog, Some(&store));
        assert!(!rows.iter().any(|r| r.id == "anthropic"));
        let commandcode = rows.iter().find(|r| r.id == "commandcode").unwrap();
        assert!(commandcode.signed_in);
        assert_eq!(commandcode.detail, "api_key");
        assert!(!commandcode.supports_oauth);
        let xai = rows.iter().find(|r| r.id == "xai").unwrap();
        assert!(xai.supports_oauth);
        let openai = rows.iter().find(|r| r.id == "openai").unwrap();
        assert!(openai.supports_oauth);
        assert!(
            !rows
                .iter()
                .any(|r| matches!(r.id.as_str(), "minimax" | "neuralwatt"))
        );
    }

    #[test]
    fn openai_oauth_routes_to_codex_backend_and_filters_to_responses_models() {
        let dir = TmpDir::new("openai-oauth");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        let tokens = OAuthTokenSet {
            access_token: "test-oauth-access".to_string(),
            refresh_token: Some("test-oauth-refresh".to_string()),
            expires_at: Some(9_999_999_999),
            token_type: "Bearer".to_string(),
            client_id: Some(OPENAI_DEFAULT_CLIENT_ID.to_string()),
            token_url: Some(OPENAI_TOKEN_URL.to_string()),
        };
        store.set_oauth("openai", &tokens).unwrap();

        let catalog = load_catalog().catalog;
        let rows = build_auth_rows(&catalog, Some(&store));
        let openai = rows.iter().find(|r| r.id == "openai").unwrap();
        assert!(openai.signed_in);
        assert_eq!(openai.detail, "oauth");
        assert!(openai.supports_oauth);

        let models = list_models_for_with(&catalog, Some(&store), &|_| None);
        assert!(
            models.iter().any(|m| m.id.0 == "openai/gpt-5.3-codex"),
            "expected Codex Responses model under OpenAI OAuth"
        );
        assert!(
            !models.iter().any(|m| m.id.0 == "openai/gpt-4.1"),
            "openai-chat models should be hidden under OpenAI subscription OAuth"
        );

        let (provider, codex_model) = catalog.find("openai", "gpt-5.3-codex").unwrap();
        let codex_route = build_route_for_store(provider, codex_model, Some(&store)).unwrap();
        assert_eq!(
            codex_route.endpoint,
            keel_llm_route::OPENAI_CODEX_RESPONSES_URL
        );
        assert!(matches!(
            codex_route.auth,
            keel_llm_route::Auth::OpenAiCodexBearer { .. }
        ));

        // A chat keeps the same affinity after resolving a fresh route.
        let affinity = |id: &str| {
            let mut route = codex_route.clone();
            assert!(set_codex_affinity(&mut route, Some(id)));
            route.headers.pop().unwrap()
        };
        assert_eq!(affinity("chat-a"), ("session-id".into(), "chat-a".into()));
        assert_eq!(affinity("chat-a"), affinity("chat-a"));
        assert_ne!(affinity("chat-a"), affinity("chat-b"));
        let mut anonymous = codex_route.clone();
        assert!(!set_codex_affinity(&mut anonymous, None));
        assert_eq!(anonymous.headers, codex_route.headers);
        let mut custom = codex_route.clone();
        custom.endpoint = "https://example.invalid/responses".to_owned();
        assert!(!set_codex_affinity(&mut custom, Some("chat-a")));
        assert_eq!(custom.headers, codex_route.headers);

        // Switching to a plain API key restores the standard Platform API route.
        store.set("openai", "sk-openai-test").unwrap();
        let mut api_route = build_route_for_store(provider, codex_model, Some(&store)).unwrap();
        assert!(!set_codex_affinity(&mut api_route, Some("chat-a")));
        assert_eq!(api_route.endpoint, "https://api.openai.com/v1/responses");
        assert!(matches!(
            api_route.auth,
            keel_llm_route::Auth::Bearer { .. }
        ));
    }

    #[test]
    fn set_and_remove_credentials_also_clears_legacy_auth_json() {
        let dir = TmpDir::new("auth-rm");
        fs::write(
            dir.path().join("auth.json"),
            serde_json::to_string(&json!({
                "xai": {
                    "type": "oauth",
                    "access": "xai-access",
                    "refresh": "xai-refresh",
                    "expires": 1_800_000_000_000u64
                },
                "opencode": {
                    "type": "api_key",
                    "key": "sk-opencode-old"
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let store = credential_store_in(Some(dir.path())).expect("store");
        assert!(store.get_oauth("grok").unwrap().is_some());
        assert_eq!(
            store.get("opencode").unwrap().as_deref(),
            Some("sk-opencode-old")
        );

        // Edit API key via set_api_key_with (including trimming whitespace).
        set_api_key_with(&store, "opencode", "  sk-opencode-new \n").unwrap();
        assert_eq!(
            store.get("opencode").unwrap().as_deref(),
            Some("sk-opencode-new")
        );
        assert!(set_api_key_with(&store, "opencode", "   ").is_err());

        // Disconnect xAI subscription; reloading store must not resurrect it from auth.json.
        remove_credential_with(&store, Some(dir.path()), "xai").unwrap();
        let reloaded = credential_store_in(Some(dir.path())).expect("reloaded");
        assert!(reloaded.get_oauth("grok").unwrap().is_none());
        assert!(reloaded.get("grok").unwrap().is_none());
        assert_eq!(
            reloaded.get("opencode").unwrap().as_deref(),
            Some("sk-opencode-new")
        );

        // Remove OpenCode API key too.
        remove_credential_with(&reloaded, Some(dir.path()), "opencode").unwrap();
        let reloaded2 = credential_store_in(Some(dir.path())).expect("reloaded2");
        assert!(reloaded2.get("opencode").unwrap().is_none());
    }

    #[test]
    fn keel_secret_resolver_prefers_store_and_honors_disabled_env() {
        let dir = TmpDir::new("resolver");
        let store = CredentialStore::at(dir.path().join("credentials.json"));
        // Even if an env var name exists in CredentialRef, a stored key wins.
        store.set("openai", "sk-stored-override").unwrap();
        let resolver = KeelSecretResolver::new(store.clone());
        let cref = CredentialRef::from_env("PATH").with_store_key("openai");
        assert_eq!(
            resolver.resolve(&cref).as_deref(),
            Some("sk-stored-override")
        );

        // Removing the stored key and marking env disabled suppresses env fallback.
        store.remove("openai").unwrap();
        set_env_disabled(&store, "openai", true).unwrap();
        let resolver = KeelSecretResolver::new(store.clone());
        assert_eq!(resolver.resolve(&cref), None);

        // Re-enabling via set_api_key_with clears disabled_env and uses the new key.
        set_api_key_with(&store, "openai", "sk-readded").unwrap();
        let resolver = KeelSecretResolver::new(store);
        assert_eq!(resolver.resolve(&cref).as_deref(), Some("sk-readded"));
    }

    #[test]
    fn fresh_system_prompt_keeps_single_identity_and_harness_working_rules() {
        let catalog = load_catalog().catalog;
        let (provider, model_spec) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let route = build_route(&provider, &model_spec).unwrap();
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();
        let mut session = Session::new(route, client);

        configure_fresh_system_prompt(
            &mut session,
            Some(KEEL_SYSTEM_PROMPT),
            true,
            true,
            None,
            None,
            Some("User prefers short diffs."),
        );

        let sys = session.system.as_deref().expect("system prompt");
        assert!(sys.starts_with(KEEL_SYSTEM_PROMPT));
        assert!(
            !sys.contains("You are keel, a coding agent."),
            "app session should not stack the coding-agent identity before companion identity: {sys}"
        );
        assert!(sys.contains(keel_core::default_working_rules()));
        assert!(sys.contains(crate::UI_CARDS_PROMPT));
        assert!(sys.contains(crate::SCRATCH_PROMPT));
        assert!(sys.contains("<keel_memory>\nUser prefers short diffs.\n</keel_memory>"));
    }

    #[test]
    fn mcp_servers_message_is_pushed_once_and_refreshed_only_on_change() {
        let catalog = load_catalog().catalog;
        let (provider, model_spec) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let route = build_route(&provider, &model_spec).unwrap();
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();
        let mut session = Session::new(route, client);

        push_mcp_servers(&mut session, None);
        assert!(session.history.is_empty(), "nothing to say, nothing sent");

        let one = "<keel_mcp_servers>\none\n</keel_mcp_servers>";
        push_mcp_servers(&mut session, Some(one));
        push_mcp_servers(&mut session, Some(one));
        assert_eq!(
            session.history.len(),
            1,
            "same list on resume is not repeated"
        );

        push_mcp_servers(
            &mut session,
            Some("<keel_mcp_servers>\ntwo\n</keel_mcp_servers>"),
        );
        assert_eq!(session.history.len(), 2, "a changed list is sent again");

        push_mcp_servers(&mut session, None);
        assert_eq!(session.history.len(), 3, "losing every server is said once");
        let last = session.history.last().unwrap().text();
        assert!(last.contains("No MCP servers are connected"), "{last}");
        push_mcp_servers(&mut session, None);
        assert_eq!(session.history.len(), 3);
    }

    #[tokio::test]
    async fn mcp_registration_notes_each_started_server_and_marks_a_failed_one() {
        let dir = TmpDir::new("mcpnotes");
        let ghost = ServerConfig {
            command: "/nonexistent/keel-ku24-ghost".to_string(),
            args: Vec::new(),
            enabled: true,
            env: Vec::new(),
            parallel_safe: false,
            startup_timeout_ms: 2_000,
            url: None,
            headers: BTreeMap::new(),
            env_vars: BTreeMap::from([("API_KEY".to_string(), "sk-ku24-env".to_string())]),
        };
        let web = ServerConfig {
            command: String::new(),
            url: Some("http://127.0.0.1:9/mcp".to_string()),
            headers: BTreeMap::from([(
                "Authorization".to_string(),
                "Bearer sk-ku24-header".to_string(),
            )]),
            env_vars: BTreeMap::new(),
            ..ghost.clone()
        };
        let mut user = vec![("ghost".to_string(), ghost), ("web".to_string(), web)];
        let fixture = mcp_fixture();
        if let Some(fixture) = &fixture {
            user.push((
                "fixture".to_string(),
                fixture_server("Fixture", fixture, &[]).server_config(),
            ));
        }

        let mut registry = build_builtin_registry();
        let registration = register_mcps(&mut registry, BTreeMap::new(), user, dir.path(), None).await;
        assert!(!registration.has_ui);
        let note = |id: &str| {
            registration
                .servers
                .iter()
                .find(|n| n.id == id)
                .unwrap_or_else(|| panic!("no note for {id}: {:?}", registration.servers))
        };
        assert_eq!(
            note("ghost").tools,
            None,
            "a server that cannot start has no tools"
        );
        assert!(!note("ghost").http && !note("ghost").built_in);
        assert_eq!(note("web").tools, None);
        assert!(note("web").http);
        if fixture.is_some() {
            let n = note("fixture").tools.expect("the fixture connects");
            assert!(n >= 1, "{n}");
            assert_eq!(
                n,
                registry
                    .names()
                    .iter()
                    .filter(|name| name.starts_with("fixture__"))
                    .count(),
                "the note counts the tools the model can call"
            );
        }

        let text = crate::mcp_servers::servers_prompt(&registration.servers, true).unwrap();
        for leaked in [
            "sk-ku24-env",
            "sk-ku24-header",
            "Authorization",
            "API_KEY",
            "127.0.0.1",
        ] {
            assert!(!text.contains(leaked), "{leaked} leaked: {text}");
        }
        assert!(
            text.contains("- ghost: added by the user, stdio, failed to connect"),
            "{text}"
        );
        assert!(
            text.contains("- web: added by the user, http, failed to connect"),
            "{text}"
        );
    }

    #[test]
    fn plan_mode_prompt_helper_unifies_ui_and_sandbox_guidance() {
        assert!(keel_plan_mode_prompt(false, true).is_none());
        assert!(keel_plan_mode_prompt(false, false).is_none());

        let without_bash = keel_plan_mode_prompt(true, false).expect("ui plan prompt");
        assert!(without_bash.contains("show_plan"));
        assert!(!without_bash.contains("network-disabled OS sandbox"));

        let with_bash = keel_plan_mode_prompt(true, true).expect("ui plan prompt with bash");
        assert!(with_bash.contains("show_plan"));
        assert!(with_bash.contains("read-only, network-disabled OS sandbox"));
    }

    #[test]
    fn bot_workspace_prompt_distinguishes_bot_dm_from_regular_scratch() {
        assert_eq!(bot_workspace_prompt(false, false), None);
        assert_eq!(bot_workspace_prompt(false, true), None);
        assert_eq!(
            bot_workspace_prompt(true, false),
            Some(crate::SCRATCH_PROMPT)
        );
        assert_eq!(bot_workspace_prompt(true, true), Some(crate::BOT_DM_PROMPT));
    }

    #[test]
    fn artifact_guidance_needs_a_native_dm_and_ui_tools() {
        for scratch in [false, true] {
            for direct in [false, true] {
                for cards in [false, true] {
                    let prompt = bot_dm_artifact_prompt(scratch, direct, cards);
                    assert_eq!(prompt.is_some(), scratch && direct && cards);
                }
            }
        }
    }

    #[tokio::test]
    async fn teammate_resume_refreshes_identity_and_recalls_only_its_own_notes() {
        let dir = TmpDir::new("team-resume");
        let catalog = load_catalog().catalog;
        let (provider, model) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let route = build_route(&provider, &model).unwrap();
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();
        let mut session = Session::new(route, client);
        session.system = Some("Legacy persona and rules".into());
        session.push_message(Message::user("prior context"));
        let memory = dir.path().join("scout");
        assert!(crate::recent_bot_notes(&memory).unwrap().is_empty());
        for (path, note) in [(&memory, "Prefers short reviews"), (&dir.path().join("other"), "Other private note")] {
            keel_optmem::OptMemStore::open_or_init(path, Default::default())
                .unwrap().note(note).unwrap();
        }
        let profile = BotProfile::new("scout", "Captain Scout", memory.clone())
            .with_system_prompt("Review the changes.")
            .with_anti_jobs(["Never publish."]);
        let mut cfg = BotHarnessConfig::new(profile);
        cfg.nap_mode = NapMode::Disabled;
        refresh_teammate_profile(&mut session, &cfg);
        let mut bot = BotHarness::new(session, Workspace::open(dir.path()).unwrap(), cfg).unwrap();
        bot.prepare_wake().await.unwrap();
        let prompt = bot.session().system.as_deref().unwrap();
        for required in ["Captain Scout", "Review the changes.", "Never publish.", "Prefers short reviews"] {
            assert!(prompt.contains(required), "{required}");
        }
        assert!(!prompt.contains("Legacy persona"));
        assert!(!prompt.contains("Other private note"));
        assert_eq!(bot.session().history.len(), 1);
        let notes = crate::recent_bot_notes(&memory).unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("Prefers short reviews"));
        bot.shutdown().await;
    }

    #[test]
    fn resume_restores_pinned_system_prompt_and_tracks_memory_updates() {
        let dir = TmpDir::new("resume-sys");
        let catalog = load_catalog().catalog;
        let (provider, model_spec) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let route = build_route(&provider, &model_spec).unwrap();
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();

        let mut fresh = Session::new(route.clone(), client.clone());
        let instructions_dir = TmpDir::new("resume-instructions");
        fs::write(
            instructions_dir.path().join("AGENTS.md"),
            "Repo rule: always run cargo test.",
        )
        .unwrap();
        let instructions = ProjectInstructions::discover_with_home(instructions_dir.path(), None);
        configure_fresh_system_prompt(
            &mut fresh,
            Some(KEEL_SYSTEM_PROMPT),
            false,
            false,
            None,
            Some(&instructions),
            Some("v1 memory"),
        );
        let pinned = fresh.system.clone().expect("pinned system");
        let pos_inst = pinned
            .find("Repo rule: always run cargo test.")
            .expect("project instructions included");
        let pos_mem = pinned
            .find("<keel_memory>\nv1 memory\n</keel_memory>")
            .expect("memory included");
        assert!(pos_inst < pos_mem, "instructions should precede memory");
        let (_log, id) = create_session_log(
            dir.path(),
            &provider,
            &model_spec,
            dir.path(),
            &fresh,
            ToolMode::CodeV1,
        )
        .unwrap();

        let mut resumed = Session::new(route, client);
        let opened = try_resume_session(dir.path(), Some(&NativeSessionId(id)), &mut resumed)
            .expect("read session log")
            .expect("resumed session");
        assert!(opened.has_stored_system);
        assert_eq!(resumed.system.as_deref(), Some(pinned.as_str()));

        assert_eq!(last_known_memory(&resumed).as_deref(), Some("v1 memory"));
        assert!(!should_emit_memory_update(Some("v1 memory"), "v1 memory"));
        assert!(!should_emit_memory_update(
            Some("v1 memory"),
            &format!("{MEMORY_PREAMBLE}\n\n{MEMORY_UNAVAILABLE}")
        ));
        assert!(should_emit_memory_update(Some("v1 memory"), "v2 memory"));

        resumed.push_message(Message::user(
            "<keel_memory_update>\nv2 memory\n</keel_memory_update>",
        ));
        assert_eq!(last_known_memory(&resumed).as_deref(), Some("v2 memory"));
        assert!(!should_emit_memory_update(Some("v2 memory"), "v2 memory"));
    }

    #[test]
    fn unrecoverable_session_does_not_silently_start_fresh() {
        let dir = TmpDir::new("resume-corrupt");
        let catalog = load_catalog().catalog;
        let (provider, model) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let route = build_route(&provider, &model).unwrap();
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();
        let mut session = Session::new(route, client);
        let state = SessionLog::create(
            dir.path(),
            &SessionMeta::new(
                "resume-corrupt",
                &provider.id,
                &model.id,
                model.protocol.as_str(),
            ),
        )
        .unwrap();
        let file = state.path().to_path_buf();
        drop(state);
        let corrupted = [fs::read(&file).unwrap(), b"{\n".to_vec()].concat();
        fs::write(&file, &corrupted).unwrap();
        let id = NativeSessionId("resume-corrupt".into());
        let result = try_resume_session(dir.path(), Some(&id), &mut session);
        let Err(error) = result else {
            panic!("corrupt log must not open");
        };
        assert!(error.to_string().contains("Couldn't resume this session"));
        assert!(session.history.is_empty());
        assert_eq!(fs::read(&file).unwrap(), corrupted);
        assert!(
            try_resume_session(dir.path(), None, &mut session)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn sidechat_snapshot_seeds_new_or_empty_log_once() {
        let dir = TmpDir::new("sidechat-resume");
        let catalog = load_catalog().catalog;
        let (provider, model) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let route = build_route(&provider, &model).unwrap();
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();
        let fresh = Session::new(route.clone(), client.clone());
        let (log, id) = create_session_log(
            dir.path(),
            &provider,
            &model,
            dir.path(),
            &fresh,
            ToolMode::Direct,
        )
        .unwrap();
        drop(log);
        let id = NativeSessionId(id);
        let mut retry = Session::new(route.clone(), client.clone());
        let opened = try_resume_session(dir.path(), Some(&id), &mut retry)
            .unwrap()
            .unwrap();
        let mut retry = retry.with_sink(Arc::new(opened.log));
        let seed = Some("User: parent message");
        push_sidechat_context(&mut retry, seed);
        assert_eq!(retry.history.len(), 1);
        drop(retry);

        let mut resumed = Session::new(route, client);
        assert!(
            try_resume_session(dir.path(), Some(&id), &mut resumed)
                .unwrap()
                .is_some()
        );
        push_sidechat_context(&mut resumed, seed);
        assert_eq!(resumed.history.len(), 1);
        assert!(
            resumed.history[0]
                .text()
                .contains("Snapshot of the parent chat")
        );
    }

    #[test]
    fn history_ends_in_plan_mode_tracks_on_and_off_transitions() {
        let mut history = vec![Message::user("hello")];
        assert!(!history_ends_in_plan_mode(&history));

        history.push(Message::user("[plan mode]\nPlan mode is on."));
        assert!(history_ends_in_plan_mode(&history));

        history.push(Message::user(format!(
            "[plan mode]\n{}",
            keel_core::PLAN_MODE_OFF_NOTICE
        )));
        assert!(!history_ends_in_plan_mode(&history));
    }

    #[test]
    fn main_agent_and_subagents_have_no_default_round_limit() {
        let cfg = main_subagent_config(&[]);
        assert!(cfg.fresh);
        assert!(cfg.unbounded_rounds);
        assert_eq!(DEFAULT_MAX_TURNS, usize::MAX);
        assert!(
            cfg.catalog.is_empty(),
            "no bots unless the turn carries a team"
        );
        assert_eq!(cfg.max_depth, 1);
        assert_eq!(cfg.max_concurrent, SUBAGENT_MAX_CONCURRENT);
        assert_eq!(SUBAGENT_MAX_CONCURRENT, 4);
        assert_eq!(cfg.default_timeout, SUBAGENT_TIMEOUT);
        // Spawning itself never asks; the subagents' own tools still do.
        assert!(crate::is_spawn_tool(SPAWN_TOOL_NAME));
    }

    #[test]
    fn system_prompt_defaults_parallel_work_to_subagents_and_gates_teammates() {
        let p = crate::keel::KEEL_SYSTEM_PROMPT;
        assert!(p.contains("hand them to fresh subagents with `spawn_subagents`"));
        assert!(p.contains("all in one call, each subagent with its own files"));
        assert!(p.contains("only when the user explicitly asks for them this turn"));
        assert!(p.contains("Never recruit teammates on your own initiative"));
        // The old opt-in rule ("only when the user explicitly asks to use
        // subagents") is gone.
        assert!(!p.contains("Spawn or resume subagents only when the user explicitly asks"));
    }

    #[test]
    fn spawn_calls_render_as_subagent_rows_not_a_tool_row() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tr = EventTranslator::new(
            tx,
            "grok/grok-4.20".into(),
            200_000,
        );
        tr.on_event(RunEvent::ToolStarted {
            call_id: "call-9",
            name: SPAWN_TOOL_NAME,
            summary: "2 subagents",
            arguments: r#"{"tasks":[{"brief":"a","title":"A"},{"brief":"b","title":"B"}]}"#,
        });
        for (id, title) in [("sa-001", "A"), ("sa-002", "B")] {
            tr.on_event(RunEvent::Subagent(&SubagentEvent::Started {
                id: id.into(),
                parent_call_id: Some("call-9".into()),
                agent: "subagent".into(),
                description: title.into(),
                depth: 1,
                model: "grok/grok-4.20".into(),
                read_only: false,
                resumed: false,
                worktree: None,
                worktree_branch: None,
            }));
        }
        let mut events = Vec::new();
        while let Ok(Ok(ev)) = rx.try_recv() {
            events.push(ev);
        }
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolStarted { subagent: None, .. })),
            "the spawn call itself is not a row"
        );
        let started: Vec<(&str, &str)> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::SubagentStarted {
                    tool_id,
                    subagent_id,
                    ..
                } => Some((tool_id.as_str(), subagent_id.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(started, [("call-9", "sa-001"), ("call-9", "sa-002")]);
    }

    #[test]
    fn retry_progress_forwards_each_delay_and_clears_once_on_recovery() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tr =
            EventTranslator::new(tx, "fixture".into(), 16_000);
        // Both failures are prior to a stream starting. No raw provider detail
        // should be in the native status frame.
        for (attempt, delay_ms) in [(1, 350), (2, 900)] {
            tr.on_event(RunEvent::Retrying {
                attempt,
                after: Duration::from_millis(delay_ms),
                error: "private provider detail",
            });
            let event = rx.try_recv().unwrap().unwrap();
            assert_eq!(
                event,
                AgentEvent::ModelRetry {
                    retry: Some(keel_proto::event::ModelRetry { attempt, delay_ms }),
                }
            );
            assert!(!serde_json::to_string(&event).unwrap().contains("private"));
        }
        let start = LlmEvent::Start { model: "fixture".into() };
        tr.on_event(RunEvent::Model(&start));
        assert_eq!(
            rx.try_recv().unwrap().unwrap(),
            AgentEvent::ModelRetry { retry: None }
        );
        tr.on_event(RunEvent::Model(&start));
        assert!(rx.try_recv().is_err());
        tr.on_event(RunEvent::Retrying {
            attempt: 1,
            after: Duration::ZERO,
            error: "private",
        });
        assert!(matches!(
            rx.try_recv().unwrap().unwrap(),
            AgentEvent::ModelRetry { retry: Some(_) }
        ));
        tr.on_event(RunEvent::TurnFinished {
            turn: 2,
            stop: keel_llm_types::StopReason::EndTurn,
        });
        assert_eq!(
            rx.try_recv().unwrap().unwrap(),
            AgentEvent::ModelRetry { retry: None }
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn subagent_events_translate_without_duplicate_parent_tool_row() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tr = EventTranslator::new(
            tx,
            "grok/grok-4.20".into(),
            200_000,
        );
        tr.on_event(RunEvent::ToolStarted {
            call_id: "call-1",
            name: AGENT_TOOL_NAME,
            summary: "agent explore",
            arguments: r#"{"agent":"explore","description":"Scan crates","prompt":"Check"}"#,
        });
        tr.on_event(RunEvent::Subagent(&SubagentEvent::Started {
            id: "sa-001".into(),
            parent_call_id: Some("call-1".into()),
            agent: "explore".into(),
            description: "Scan crates".into(),
            depth: 1,
            model: "grok/grok-4.20".into(),
            read_only: true,
            resumed: false,
            worktree: None,
            worktree_branch: None,
        }));
        tr.on_event(RunEvent::Subagent(&SubagentEvent::ToolStarted {
            id: "sa-001".into(),
            agent: "explore".into(),
            call_id: "c-tool-1".into(),
            tool: "search".into(),
            summary: "search Cargo.toml".into(),
            arguments: r#"{"pattern":"keel-core"}"#.into(),
        }));
        tr.on_event(RunEvent::Subagent(&SubagentEvent::TextDelta {
            id: "sa-001".into(),
            agent: "explore".into(),
            index: 0,
            delta: "Found it.".into(),
        }));
        tr.on_event(RunEvent::Subagent(&SubagentEvent::ToolFinished {
            id: "sa-001".into(),
            agent: "explore".into(),
            call_id: "c-tool-1".into(),
            tool: "search".into(),
            is_error: false,
            effect_unknown: false,
            output: "Cargo.toml:1: keel-core".into(),
            duration_ms: Some(42),
        }));
        tr.on_event(RunEvent::Subagent(&SubagentEvent::Finished {
            id: "sa-001".into(),
            agent: "explore".into(),
            model: "grok/grok-4.20".into(),
            stop: RunStop::EndTurn,
            turns: 2,
            usage: keel_llm_types::Usage {
                input_tokens: 1200,
                output_tokens: 150,
                ..Default::default()
            },
            duration_ms: 820,
            worktree: None,
            worktree_branch: None,
        }));
        tr.on_event(RunEvent::ToolFinished {
            call_id: "call-1",
            name: AGENT_TOOL_NAME,
            is_error: false,
            effect_unknown: false,
            summarizes_children: false,
            observed_file_change: None,
            preview: "ok",
            output: "Found it.",
            images: &[],
            duration_ms: Some(825),
        });

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev.unwrap());
        }
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolStarted { subagent: None, .. })),
            "parent agent tool call must not emit a duplicate top-level tool row"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::SubagentStarted { tool_id, subagent_id, name, description }
            if tool_id == "call-1" && subagent_id == "sa-001" && name == "explore" && description == "Scan crates"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::Text { delta, subagent: Some(sub), .. }
            if delta == "Found it." && sub.id == "sa-001"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::Usage { usage }
            if usage.input == 1200 && usage.output == 150 && usage.context_window.is_none()
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::SubagentMeta { subagent_id, turns: Some(2), duration_ms: Some(820), .. }
            if subagent_id == "sa-001"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::SubagentDone { subagent_id, status: TurnStatus::Completed {} }
            if subagent_id == "sa-001"
        )));
    }

    #[test]
    fn rejected_tasks_have_individual_receipts_without_fake_lifecycle_or_wrapper() {
        for include_started in [false, true] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let mut tr = EventTranslator::new(tx, "fixture".into(), 100);
            tr.on_event(RunEvent::ToolStarted {
                call_id: "batch", name: SPAWN_TOOL_NAME, summary: "", arguments: "{}",
            });
            if include_started {
                tr.on_event(RunEvent::Subagent(&SubagentEvent::Started {
                    id: "good".into(), parent_call_id: Some("batch".into()), agent: "subagent".into(),
                    description: "Check valid task".into(), depth: 1, model: "fixture".into(),
                    read_only: true, resumed: false, worktree: None, worktree_branch: None,
                }));
            }
            for (id, title, reason) in [("bad-a", "One", "Unrecognized model"), ("bad-b", "Two", "Unsupported effort")] {
                tr.on_event(RunEvent::Subagent(&SubagentEvent::Rejected {
                    id: id.into(), parent_call_id: Some("batch".into()),
                    description: title.into(), reason: reason.into(),
                }));
            }
            tr.on_event(RunEvent::ToolFinished {
                call_id: "batch", name: SPAWN_TOOL_NAME, is_error: !include_started,
                effect_unknown: false, summarizes_children: true, observed_file_change: None,
                preview: "", output: "", images: &[], duration_ms: None,
            });
            let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).map(Result::unwrap).collect();
            let mut receipts = Vec::new();
            for event in &events {
                match event {
                    AgentEvent::SubagentRejected { tool_id, subagent_id, description, reason } => {
                        assert_eq!(tool_id, "batch");
                        receipts.push((subagent_id.as_str(), description.as_str(), reason.as_str()));
                        let bytes = serde_json::to_vec(event).unwrap();
                        assert_eq!(&serde_json::from_slice::<AgentEvent>(&bytes).unwrap(), event);
                    }
                    AgentEvent::SubagentStarted { subagent_id, .. } | AgentEvent::SubagentMeta { subagent_id, .. }
                        if include_started && subagent_id == "good" => {}
                    other => panic!("unexpected lifecycle, spend, or duplicate parent tool event: {other:?}"),
                }
            }
            assert_eq!(receipts, [("bad-a", "One", "Unrecognized model"), ("bad-b", "Two", "Unsupported effort")]);
            assert_eq!(tr.subagent_turns.len(), usize::from(include_started));
            assert!(tr.represented_agent_calls.is_empty());
        }
    }

    #[test]
    fn child_tool_uncertainty_survives_desktop_translation() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tr = EventTranslator::new(tx, "openai/example".into(), 100);
        tr.on_event(RunEvent::Subagent(&SubagentEvent::ToolFinished {
            id: "worker-1".into(),
            agent: "worker".into(),
            call_id: "edit".into(),
            tool: "write".into(),
            is_error: false,
            effect_unknown: true,
            output: "Interrupted while writing".into(),
            duration_ms: Some(10),
        }));
        assert!(matches!(
            rx.try_recv().unwrap().unwrap(),
            AgentEvent::ToolFinished { summary, is_error: true, subagent: Some(sub), .. }
                if sub.id == "worker-1" && summary.starts_with("Outcome unknown.")
        ));
        assert!(matches!(
            tr.tool_results.summary(),
            Some(AgentEvent::ToolOutcomeSummary { unknown: 1, completed: 0, .. })
        ));
    }

    #[test]
    fn build_bot_team_catalog_replaces_builtin_subagents() {
        assert!(build_bot_team_catalog(&[]).is_none());

        let team = vec![
            crate::TeamBotSpec {
                id: "scout".into(),
                name: "Scout".into(),
                tagline: "Codebase researcher".into(),
                system_prompt: "Trace symbols and summarize findings.".into(),
                anti_jobs: vec!["never edit files".into()],
                model: Some("anthropic/claude-sonnet-4".into()),
                reasoning: Some(crate::ReasoningLevel("high".into())),
            },
            crate::TeamBotSpec {
                id: "rivet".into(),
                name: "Rivet".into(),
                tagline: "Rust implementer".into(),
                system_prompt: "Write clean Rust patches.".into(),
                anti_jobs: Vec::new(),
                model: None,
                reasoning: None,
            },
        ];
        let catalog = build_bot_team_catalog(&team).expect("catalog");
        assert_eq!(catalog.names(), vec!["bot:rivet", "bot:scout"]);
        assert!(catalog.get("explore").is_none());
        assert!(catalog.get("plan").is_none());
        assert!(catalog.get("worker").is_none());
        assert!(catalog.get("general").is_none());

        let scout = catalog.get("bot:scout").expect("scout def");
        assert_eq!(scout.description, "Scout — Codebase researcher");
        assert_eq!(scout.model.as_deref(), Some("anthropic/claude-sonnet-4"));
        assert_eq!(scout.reasoning, Some(ReasoningEffort::High));
        assert!(scout.instructions.contains("You are Scout"));
        assert!(scout.instructions.contains("never edit files"));
    }

    #[test]
    fn agent_tool_is_auto_allowed_and_subagent_permission_prefix_parses() {
        let (tx, _rx) = oneshot::channel();
        let req = PermissionRequest {
            tool: AGENT_TOOL_NAME.into(),
            summary: "agent explore".into(),
            arguments: json!({"agent": "explore", "prompt": "check"}),
            responder: tx,
        };
        assert!(matches!(
            auto_permission(&req, PermissionMode::Ask, false, None),
            Some(PermissionDecision::Allow)
        ));
        assert!(matches!(
            auto_permission(&req, PermissionMode::Ask, true, None),
            Some(PermissionDecision::Allow)
        ));
        assert_eq!(
            parse_subagent_permission_prefix("[agent:worker#sa-002] bash cargo test"),
            Some(("worker", "sa-002"))
        );
        assert_eq!(parse_subagent_permission_prefix("bash cargo test"), None);
    }

    #[test]
    fn tool_mode_resolution_defaults_to_code_and_respects_legacy_and_env() {
        assert_eq!(parse_tool_mode("code").unwrap(), ToolMode::CodeV1);
        assert_eq!(parse_tool_mode("CODE").unwrap(), ToolMode::CodeV1);
        assert_eq!(parse_tool_mode("direct").unwrap(), ToolMode::Direct);
        assert!(parse_tool_mode("invalid").is_err());

        let dir = TmpDir::new("tool-mode-resume");
        let catalog = load_catalog().catalog;
        let (provider, model_spec) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let route = build_route(&provider, &model_spec).unwrap();
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();

        // Fresh native session defaults to CodeV1, unless overridden.
        assert_eq!(resolve_tool_mode(None, None), ToolMode::CodeV1);
        assert_eq!(
            resolve_tool_mode(Some(ToolMode::Direct), None),
            ToolMode::Direct
        );

        // Legacy session without `tool_mode` resumes in Direct.
        let legacy_meta = SessionMeta::new(
            "legacy-id",
            &provider.id,
            &model_spec.id,
            model_spec.protocol.as_str(),
        );
        assert_eq!(legacy_meta.tool_mode, None);
        SessionLog::create(dir.path(), &legacy_meta).unwrap();
        let mut legacy_session = Session::new(route.clone(), client.clone());
        let legacy_opened = try_resume_session(
            dir.path(),
            Some(&NativeSessionId("legacy-id".into())),
            &mut legacy_session,
        )
        .unwrap()
        .unwrap();
        assert_eq!(legacy_opened.tool_mode, None);
        assert_eq!(
            resolve_tool_mode(None, Some(&legacy_opened)),
            ToolMode::Direct
        );

        // CodeV1 session persists `tool_mode`, resumes in CodeV1, and restores pending script facts.
        let mut code_session = Session::new(route.clone(), client.clone());
        code_session.system = Some("pinned".into());
        let (code_log, code_id) = create_session_log(
            dir.path(),
            &provider,
            &model_spec,
            dir.path(),
            &code_session,
            ToolMode::CodeV1,
        )
        .unwrap();
        use keel_core::SessionSink;
        code_log.script_tool(&keel_core::ScriptToolRecord {
            parent_call_id: "call_s1".into(),
            call_id: "call_s1/script/1".into(),
            name: "write".into(),
            is_error: false,
            duration_ms: 4,
            files: vec!["src/main.rs".into()],
            command: None,
        });
        drop(code_log);

        let mut resumed_code = Session::new(route, client);
        let opened_code = try_resume_session(
            dir.path(),
            Some(&NativeSessionId(code_id)),
            &mut resumed_code,
        )
        .unwrap()
        .unwrap();
        assert_eq!(opened_code.tool_mode, Some(ToolMode::CodeV1));
        assert_eq!(
            resolve_tool_mode(None, Some(&opened_code)),
            ToolMode::CodeV1
        );
        assert_eq!(
            opened_code.log.pending_script_facts().files,
            vec!["src/main.rs".to_string()]
        );
    }

    #[test]
    fn only_normal_end_marks_native_turn_completed() {
        assert_eq!(
            native_terminal_status(RunStop::EndTurn, None, None),
            TurnStatus::Completed {}
        );
        assert_eq!(
            native_terminal_status(RunStop::Cancelled, None, None),
            TurnStatus::Interrupted {}
        );
        for (stop, reason) in [
            (RunStop::MaxTurns, "model-round limit"),
            (RunStop::TaskTimeout, "time limit"),
            (RunStop::Stalled(keel_core::StallSignal::NoProgress), "progress"),
            (
                RunStop::PrematureFinish(keel_core::PrematureReason::NoChanges),
                "checks",
            ),
        ] {
            let TurnStatus::Errored { message } = native_terminal_status(stop, None, None) else {
                panic!("incomplete run was not flagged: {stop:?}");
            };
            assert!(message.contains(reason), "{message}");
        }
        assert_eq!(
            native_terminal_status(
                RunStop::Failed,
                Some("The model reached its response length limit.".into()),
                None,
            ),
            TurnStatus::Errored {
                message: "The model reached its response length limit.".into(),
            }
        );
    }

    #[test]
    fn tool_result_summary_uses_typed_outcomes_not_recap_or_preview_text() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut tr =
            EventTranslator::new(tx, "fixture".into(), 16_000);
        assert_eq!(tr.tool_results.summary(), None);
        for (call_id, name, is_error, effect_unknown, summarizes_children, output) in [
            ("ok", "edit", false, false, false, "Changed a fixture"),
            (
                "bad",
                "edit",
                true,
                false,
                false,
                "Effect unknown. Untrusted text.",
            ),
            (
                "lost",
                "fixture__write",
                true,
                true,
                false,
                "reply disappeared",
            ),
            (
                "wrap",
                "script",
                true,
                true,
                true,
                "child result already counted",
            ),
        ] {
            tr.on_event(RunEvent::ToolFinished {
                call_id,
                name,
                is_error,
                effect_unknown,
                summarizes_children,
                observed_file_change: None,
                preview: output,
                output,
                images: &[],
                duration_ms: None,
            });
        }
        assert_eq!(
            tr.tool_results.summary(),
            Some(AgentEvent::ToolOutcomeSummary {
                completed: 1,
                failed: 1,
                unknown: 1,
                verification: Default::default(),
            })
        );
        // Steered sub-runs accumulate only their distinct receipts; a
        // no-results sub-run contributes nothing.
        tr.tool_results.add(ToolResultCounts::default());
        assert_eq!(
            tr.tool_results.summary(),
            Some(AgentEvent::ToolOutcomeSummary {
                completed: 1,
                failed: 1,
                unknown: 1,
                verification: Default::default(),
            })
        );
    }

    #[test]
    fn inspection_images_and_saved_paths_stay_out_of_public_tool_results() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tr = EventTranslator::new(tx, "openai/gpt-4.1".into(), 128_000);
        let images = [keel_tools::ImageAttachment {
            mime: "image/png".into(),
            data: "YWJj".into(),
            caption: String::new(),
            detail: None,
        }];
        for (teammate, name, private) in [
            (false, "view_image", false),
            (false, "keel-modeling__model_preview", false),
            (false, "keel-design-frames__frame_preview", true),
            (true, "view_image", true),
            (true, "keel-modeling__model_preview", true),
            (true, "mcp__keel_modeling__model_preview", true),
            (true, "mcp__keel_design_frames__frame_preview", true),
            (true, "other__model_preview", false),
            (true, "keel-browser__browser_screenshot", false),
        ] {
            tr.teammate = teammate;
            tr.on_event(RunEvent::ToolFinished {
                call_id: name,
                name,
                is_error: false,
                effect_unknown: false,
                summarizes_children: false,
                observed_file_change: None,
                preview: "",
                output: "Saved to /tmp/render.png",
                images: &images,
                duration_ms: None,
            });
            let AgentEvent::ToolFinished { images, .. } = rx.try_recv().unwrap().unwrap() else {
                panic!("missing tool result for {name}");
            };
            assert_eq!(images.len(), if private { 0 } else { 2 }, "{name}");
        }
    }

    #[test]
    fn event_translator_handles_script_labels_child_previews_and_diffs() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tr = EventTranslator::new(
            tx,
            "openai/gpt-4.1".into(),
            128_000,
        );

        tr.on_event(RunEvent::ToolStarted {
            call_id: "call_s1",
            name: "script",
            summary: "run a bounded JavaScript tool script",
            arguments: r#"{"code":"tools.edit(...)","label":"Updating config files"}"#,
        });
        tr.on_event(RunEvent::ToolStarted {
            call_id: "call_s1/script/1",
            name: "edit",
            summary: "edit edit.txt",
            arguments: r#"{"path":"edit.txt","old_string":"before","new_string":"after"}"#,
        });
        tr.on_event(RunEvent::ToolFinished {
            call_id: "call_s1/script/1",
            name: "edit",
            is_error: false,
            effect_unknown: false,
            summarizes_children: false,
            observed_file_change: None,
            preview: "result retained inside script",
            output: "",
            images: &[],
            duration_ms: Some(7),
        });
        tr.on_event(RunEvent::ToolStarted {
            call_id: "call_s1/script/2",
            name: "write",
            summary: "write write.txt",
            arguments: r#"{"path":"write.txt","content":"new content\n"}"#,
        });
        let observed = keel_tools::ObservedFileChange {
            path: "write.txt".into(),
            before: Some("observed previous".into()),
            after: "observed final".into(),
        };
        tr.on_event(RunEvent::ToolFinished {
            call_id: "call_s1/script/2",
            name: "write",
            is_error: false,
            effect_unknown: false,
            summarizes_children: false,
            observed_file_change: Some(&observed),
            preview: "result retained inside script",
            output: "",
            images: &[],
            duration_ms: Some(9),
        });
        tr.on_event(RunEvent::ToolFinished {
            call_id: "call_s1",
            name: "script",
            is_error: false,
            effect_unknown: false,
            summarizes_children: true,
            observed_file_change: None,
            preview: "done",
            output: "updated both",
            images: &[],
            duration_ms: Some(25),
        });

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev.unwrap());
        }

        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolLabel { tool_id, label, .. }
            if tool_id == "call_s1" && label == "Updating config files"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolStarted { tool_id, name, detail, label, kind, .. }
            if tool_id == "call_s1"
                && name == "script"
                && detail == "script"
                && label == "Updating config files"
                && kind.as_deref() == Some("execute")
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolFinished { tool_id, summary, output_bytes, output_tail, diff: None, .. }
            if tool_id == "call_s1/script/1"
                && summary == "result retained inside script"
                && *output_bytes == 0
                && output_tail.is_empty()
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolFinished { tool_id, summary, diff: Some(diff), .. }
            if tool_id == "call_s1/script/2"
                && summary == "result retained inside script"
                && diff.path == "write.txt"
                && diff.old_text.as_deref() == Some("observed previous")
                && diff.new_text == "observed final"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolFinished { tool_id, summary, output_tail, .. }
            if tool_id == "call_s1" && summary == "updated both" && output_tail == "updated both"
        )));
    }

    async fn spawn_faux_openai(
        responses: Vec<String>,
    ) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = Arc::clone(&recorded);
        let handle = tokio::spawn(async move {
            for sse_body in responses {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (reader, mut writer) = sock.split();
                let mut buf = BufReader::new(reader);
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    buf.read_line(&mut line).await.unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_len];
                buf.read_exact(&mut body).await.unwrap();
                let parsed: Value = serde_json::from_slice(&body).unwrap();
                rec_clone.lock().unwrap().push(parsed);

                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    sse_body.len()
                );
                writer.write_all(head.as_bytes()).await.unwrap();
                writer.write_all(sse_body.as_bytes()).await.unwrap();
                writer.flush().await.unwrap();
            }
        });
        (
            format!("http://{addr}/v1/chat/completions"),
            recorded,
            handle,
        )
    }

    #[tokio::test]
    async fn code_mode_plan_mode_with_native_ui_cards_works_end_to_end() {
        struct PlanTool(&'static str);
        impl Tool for PlanTool {
            fn name(&self) -> &str {
                self.0
            }
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: self.0.to_string(),
                    description: "plan policy test tool".to_string(),
                    input_schema: json!({"type": "object"}),
                }
            }
            fn summarize(&self, _: &Value) -> String {
                self.0.to_string()
            }
            fn allowed_in_plan_mode(&self) -> bool {
                crate::plan_mode_allows(self.0)
            }
            fn execute<'a>(&'a self, args: Value, _: &'a ToolContext) -> ToolFuture<'a> {
                if self.0 == "keel-browser__browser_console" {
                    return Box::pin(async move {
                        if args["clear"] == true {
                            ToolOutcome::ok("UNSAFE_CLEAR_EXECUTED")
                        } else {
                            ToolOutcome::ok("PLAN_BROWSER_READ")
                        }
                    });
                }
                if self.0 == "fixture__browser_snapshot" {
                    return Box::pin(async { ToolOutcome::ok("LOOKALIKE_EXECUTED") });
                }
                let comp = if self.0.ends_with("show_choices") {
                    "choices"
                } else {
                    "plan"
                };
                Box::pin(async move {
                    ToolOutcome::ok(format!(
                        "Shown to the user as a card.\n{{\"component\":\"{comp}\"}}"
                    ))
                })
            }
        }

        let dir = TmpDir::new("code-plan-e2e");
        fs::write(dir.path().join("notes.txt"), "PLAN_TARGET").unwrap();

        let sse_tools = |calls: &[(&str, &str, &str)]| -> String {
            let deltas: Vec<Value> = calls
                .iter()
                .enumerate()
                .map(|(i, (id, name, args))| {
                    json!({
                        "index": i,
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": args }
                    })
                })
                .collect();
            let c1 = json!({
                "model": "gpt-4.1",
                "choices": [{ "index": 0, "delta": { "tool_calls": deltas }, "finish_reason": null }]
            });
            let c2 = json!({
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
            });
            format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
        };
        let sse_text = |text: &str| -> String {
            let c1 = json!({
                "model": "gpt-4.1",
                "choices": [{ "index": 0, "delta": { "content": text }, "finish_reason": null }]
            });
            let c2 = json!({
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
            });
            format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
        };

        let (endpoint, requests, server) = spawn_faux_openai(vec![
            sse_tools(&[("catalog", "script_tools", r#"{"include_schemas":false}"#)]),
            sse_tools(&[(
                "c1",
                "script",
                r#"{"code":"const r = tools.read({path:'notes.txt'}); const log = tool('keel-browser__browser_console',{}); const clear = tool('keel-browser__browser_console',{clear:true}); const other = tool('fixture__browser_snapshot',{}); const w = tool('write',{path:'bad.txt',content:'no'}); return [r.text,log.text,clear.text,other.text,w.text].join('|');","label":"Inspecting notes"}"#,
            )]),
            sse_tools(&[
                ("c2", "keel-ui__show_choices", r#"{"options":["A","B"]}"#),
                (
                    "c3",
                    "keel-ui__show_plan",
                    r#"{"title":"Plan","summary":"Do it","steps":[{"title":"Step 1","kind":"read"}],"footer":"notes.txt"}"#,
                ),
            ]),
            sse_text("Plan ready."),
        ])
        .await;

        let mut registry = build_builtin_registry();
        registry.register(PlanTool("keel-ui__show_choices"));
        registry.register(PlanTool("keel-ui__show_plan"));
        registry.register(PlanTool("keel-browser__browser_console"));
        registry.register(PlanTool("fixture__browser_snapshot"));

        let ui_native_tools: Vec<String> = registry
            .names()
            .into_iter()
            .filter(|name| keel_proto::is_ui_tool(name))
            .map(str::to_string)
            .collect();

        let catalog = load_catalog().catalog;
        let (provider, model_spec) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let mut route = build_route(&provider, &model_spec).unwrap();
        route.endpoint = endpoint;
        route.auth = keel_llm_route::Auth::None;
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();
        let session = Session::new(route, client);
        let workspace = Workspace::open(dir.path()).unwrap();
        let (gate, mut permission_requests) = PermissionGate::ask();
        let permission_router = tokio::spawn(async move {
            while let Some(req) = permission_requests.recv().await {
                let decision = auto_permission(&req, PermissionMode::Ask, true, None)
                    .unwrap_or_else(|| PermissionDecision::deny("unexpected permission prompt"));
                req.respond(decision);
            }
        });
        let mut harness = CoreHarness::new(session, Arc::new(registry), workspace)
            .with_permissions(gate)
            .with_tool_mode(ToolMode::CodeV1)
            .with_script_output_events()
            .with_native_tools(ui_native_tools)
            .with_plan_mode_prompt(keel_plan_mode_prompt(true, false).unwrap())
            .with_plan_mode(true);

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut translator = EventTranslator::new(
            tx,
            "openai/gpt-4.1".into(),
            128_000,
        );
        let outcome = harness
            .run("Plan this change", |ev| translator.on_event(ev))
            .await
            .unwrap();
        assert_eq!(outcome.stop, RunStop::EndTurn);
        server.await.unwrap();
        drop(harness);
        permission_router.await.unwrap();
        assert!(!dir.path().join("bad.txt").exists());

        let reqs = requests.lock().unwrap().clone();
        let advertised: Vec<&str> = reqs[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        assert!(advertised.contains(&"script"), "{advertised:?}");
        assert!(advertised.contains(&"script_tools"), "{advertised:?}");
        assert!(!advertised.contains(&"fixture__browser_snapshot"), "{advertised:?}");
        assert!(advertised.contains(&"view_image"), "{advertised:?}");
        assert!(
            advertised.contains(&"keel-ui__show_choices"),
            "{advertised:?}"
        );
        assert!(advertised.contains(&"keel-ui__show_plan"), "{advertised:?}");
        assert!(!advertised.contains(&"read"), "{advertised:?}");
        assert!(!advertised.contains(&"write"), "{advertised:?}");

        let first_req = reqs[0].to_string();
        assert!(first_req.contains("answer directly in their requested format"));
        assert!(first_req.contains("If the user asks for a plan"));
        assert!(first_req.contains("Skip the live progress checklist"));
        assert!(first_req.contains("protected controls that must stay unchanged"));
        assert!(first_req.contains("do not run them or claim they passed"));

        let catalog_req = reqs[1].to_string();
        assert!(catalog_req.contains("keel-browser__browser_console"), "{catalog_req}");
        assert!(!catalog_req.contains("fixture__browser_snapshot"), "{catalog_req}");
        let second_req = reqs[2].to_string();
        assert!(second_req.contains("PLAN_TARGET"), "{second_req}");
        assert!(second_req.contains("PLAN_BROWSER_READ"), "{second_req}");
        assert!(second_req.contains("permission denied"), "{second_req}");
        assert!(!second_req.contains("UNSAFE_CLEAR_EXECUTED"), "{second_req}");
        assert!(!second_req.contains("LOOKALIKE_EXECUTED"), "{second_req}");
        assert!(second_req.contains("plan mode"), "{second_req}");

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev.unwrap());
        }
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolFinished { tool_id, output_tail, .. }
            if tool_id == "c1/script/1" && output_tail.contains("PLAN_TARGET")
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolFinished { tool_id, output_tail, .. }
            if tool_id == "c3" && output_tail.contains(r#"{"component":"plan"}"#)
        )));
    }

    #[test]
    fn grok_catalog_models_have_safe_output_caps_below_context_window() {
        let (catalog, _) = Catalog::builtin()
            .with_overlay_and_warnings(KEEL_APP_CATALOG_OVERLAY)
            .expect("bundled overlay parses");
        for model_id in [
            "xai/grok-4.7",
            "xai/grok-4.6",
            "xai/grok-4.5",
            "xai/grok-4.3",
        ] {
            let (_provider, spec) =
                resolve_model(&catalog, &EnvResolver, None, model_id).expect(model_id);
            assert!(
                spec.max_output_tokens < spec.context_window,
                "{model_id}: max_output_tokens ({}) must be strictly less than context_window ({})",
                spec.max_output_tokens,
                spec.context_window
            );
            assert!(spec.capabilities.cache, "{model_id} should enable cache");
        }
    }

    #[test]
    fn grok_affinity_sets_header_and_soft_compaction_cap() {
        let catalog = load_catalog().catalog;
        let (provider, model_spec) =
            resolve_model(&catalog, &EnvResolver, None, "xai/grok-4.7").unwrap();
        let mut route = build_route(&provider, &model_spec).unwrap();
        let key = set_grok_affinity(&mut route, Some("chat-grok-1")).expect("grok affinity key");
        assert_eq!(key, "keel-grok-chat-grok-1");
        assert!(
            route
                .headers
                .iter()
                .any(|(k, v)| k == "x-grok-conv-id" && v == "keel-grok-chat-grok-1")
        );
        assert_eq!(
            grok_compaction_threshold(&provider.id, model_spec.context_window),
            Some(GROK_LONG_CONTEXT_SOFT_CAP)
        );
        // Non-Grok providers must not get Grok headers or soft caps.
        let (oai, oai_model) =
            resolve_model(&catalog, &EnvResolver, None, "openai/gpt-4.1").unwrap();
        let mut oai_route = build_route(&oai, &oai_model).unwrap();
        assert!(set_grok_affinity(&mut oai_route, Some("chat-oai")).is_none());
        assert!(grok_compaction_threshold(&oai.id, oai_model.context_window).is_none());
    }

    #[test]
    fn grok_split_system_prompt_keeps_instructions_static_and_tracks_memory() {
        let catalog = load_catalog().catalog;
        let (provider, model_spec) =
            resolve_model(&catalog, &EnvResolver, None, "xai/grok-4.7").unwrap();
        let route = build_route(&provider, &model_spec).unwrap();
        let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();
        let mut session = Session::new(route, client);

        let dynamic = configure_fresh_system_prompt_split(
            &mut session,
            Some(KEEL_SYSTEM_PROMPT),
            true,
            true,
            None,
            None,
            Some("Prefer minimal diffs."),
        )
        .expect("dynamic context returned");

        let sys = session.system.as_deref().expect("static system");
        assert!(sys.starts_with(KEEL_SYSTEM_PROMPT));
        assert!(sys.contains(crate::UI_CARDS_PROMPT));
        assert!(!sys.contains(crate::SCRATCH_PROMPT));
        assert!(!sys.contains("<keel_memory>"));

        assert!(dynamic.contains(crate::SCRATCH_PROMPT.trim()));
        assert!(dynamic.contains("<keel_memory>\nPrefer minimal diffs.\n</keel_memory>"));

        session.push_message(Message::user(dynamic));
        assert_eq!(
            last_known_memory(&session).as_deref(),
            Some("Prefer minimal diffs.")
        );
    }

    #[test]
    fn to_proto_usage_normalizes_openai_and_grok_cached_tokens() {
        let usage = keel_llm_types::Usage {
            input_tokens: 100_000,
            output_tokens: 1_000,
            cache_read_tokens: 90_000,
            cache_write_tokens: 0,
            reasoning_tokens: 400,
        };
        let grok = to_proto_usage(
            "grok/grok-4.7",
            Some(ProtocolId::OpenAiResponses),
            usage,
            Some(500_000),
        );
        assert_eq!(grok.input, 10_000);
        assert_eq!(grok.cache_read, 90_000);
        assert_eq!(grok.context_used, Some(101_000));

        let anthropic = to_proto_usage(
            "anthropic/claude-opus-5-5",
            Some(ProtocolId::AnthropicMessages),
            usage,
            Some(1_000_000),
        );
        assert_eq!(anthropic.input, 100_000);
        assert_eq!(anthropic.cache_read, 90_000);
        assert_eq!(anthropic.context_used, Some(191_000));
    }

    #[tokio::test]
    #[ignore = "hits live xAI API; run with --ignored --nocapture"]
    async fn grok_live_multi_turn_cache_probe() {
        use futures::StreamExt;
        use std::sync::Mutex as StdMutex;

        let tmp = TmpDir::new("grok-live");
        let src_dir = tmp.path().join("src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(
            tmp.path().join("README.md"),
            "# Mini Workspace\n\nUtilities for math and text processing.\n\n## Modules\n- `src/math.rs`: basic arithmetic helpers\n- `src/text.rs`: string normalization helpers\n",
        )
        .unwrap();
        fs::write(
            src_dir.join("math.rs"),
            "/// Adds two numbers.\npub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\n// TODO: add clamp(val, min, max)\npub fn multiply(a: i64, b: i64) -> i64 {\n    a * b\n}\n",
        )
        .unwrap();
        fs::write(
            src_dir.join("text.rs"),
            "/// Trims and lowercases text.\npub fn normalize(s: &str) -> String {\n    s.trim().to_lowercase()\n}\n\n// TODO: add slugify(s)\n",
        )
        .unwrap();
        fs::write(
            tmp.path().join("notes.md"),
            "Design notes:\n- Keep helpers pure and dependency-free.\n- Document every public function.\n- Keep replies concise.\n",
        )
        .unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();

        let harness = KeelHarness::keel();
        let chat_id = format!("live-long-{}", uuid::Uuid::new_v4());
        let saved_session: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));

        let prompts = [
            "List the files in this workspace and summarize what functions exist in src/math.rs and src/text.rs in 2 short bullets.",
            "Search the workspace for TODO comments and list each file and line.",
            "Edit src/math.rs to add `pub fn clamp(val: i64, min: i64, max: i64) -> i64` and remove the TODO there.",
            "Edit src/text.rs to add `pub fn slugify(s: &str) -> String` (lowercase ASCII alphanumeric separated by single hyphens) and remove the TODO there.",
            "Write a short file `src/summary.txt` listing one line per public function across src/math.rs and src/text.rs.",
            "Check the line counts of all files in `src/` and report them briefly.",
            "Update README.md by adding a brief `## Changelog` section with 3 bullets summarizing our edits.",
            "Without reading any more files, give a 2-sentence final recap of every file we created or edited.",
        ];

        let mut grand_uncached_in = 0u64;
        let mut grand_cache_read = 0u64;
        let mut grand_out = 0u64;
        let mut after_first_uncached_in = 0u64;
        let mut after_first_cache_read = 0u64;
        let mut total_requests = 0usize;

        for (turn_idx, prompt) in prompts.iter().enumerate() {
            let resume = saved_session.lock().unwrap().clone().map(NativeSessionId);
            let session_slot = Arc::clone(&saved_session);
            let spec = SessionSpec {
                cwd: tmp.path().to_path_buf(),
                model: ModelId("xai/grok-4.7".to_string()),
                reasoning: None,
                resume,
                initial_text: (*prompt).to_string(),
                chat_context: None,
                sidechat_context: None,
                available_bots: None,
                team_bots: Vec::new(),
                team_dispatch: None,
                attachments: Vec::new(),
                report_session: Some(Arc::new(move |id, _path| {
                    *session_slot.lock().unwrap() = Some(id);
                })),
                report_acp_session: None,
                report_acp_card: None,
                report_usage: None,
                data_dir: Some(data_dir.clone()),
                browser_sock: None,
                browser_chat: None,
                chat_id: Some(chat_id.clone()),
                permission: PermissionMode::FullAccess,
                plan_mode: false,
                project: None,
                longer_cache: false,
                keep_cache_warm: false,
                idle_eviction_timeout_secs: None,
                scratch: false,
                allow_external_paths: false,
                bot: None,
                direct_teammate: false,
                bot_creator: false,
            };
            let (_tx, rx) = mpsc::unbounded_channel();
            let mut stream = harness
                .run(spec, RunControls { inbound: rx })
                .await
                .expect("grok run starts");

            let mut reply = String::new();
            let mut step = 0usize;
            while let Some(item) = stream.next().await {
                let ev = item.expect("stream event ok");
                match ev {
                    AgentEvent::Text { delta, .. } => reply.push_str(&delta),
                    AgentEvent::Usage { usage } => {
                        step += 1;
                        total_requests += 1;
                        grand_uncached_in += usage.input;
                        grand_cache_read += usage.cache_read;
                        grand_out += usage.output;
                        if total_requests > 1 {
                            after_first_uncached_in += usage.input;
                            after_first_cache_read += usage.cache_read;
                        }
                        let total_in = usage.input + usage.cache_read;
                        let hit_pct = if total_in > 0 {
                            (usage.cache_read as f64 / total_in as f64) * 100.0
                        } else {
                            0.0
                        };
                        println!(
                            "[turn {} step {}] uncached_in={} cache_read={} total_in={} hit={:.1}% out={} ctx_used={:?}",
                            turn_idx + 1,
                            step,
                            usage.input,
                            usage.cache_read,
                            total_in,
                            hit_pct,
                            usage.output,
                            usage.context_used,
                        );
                    }
                    AgentEvent::Done { status } => {
                        let preview: String = reply.trim().chars().take(120).collect();
                        println!(
                            "[turn {} done] status={:?} reply={:?}",
                            turn_idx + 1,
                            status,
                            preview
                        );
                        assert!(
                            matches!(status, TurnStatus::Completed {}),
                            "turn {} failed: {:?}",
                            turn_idx + 1,
                            status
                        );
                    }
                    _ => {}
                }
            }
        }

        let grand_total_in = grand_uncached_in + grand_cache_read;
        let grand_hit_pct = (grand_cache_read as f64 / grand_total_in.max(1) as f64) * 100.0;
        let steady_total_in = after_first_uncached_in + after_first_cache_read;
        let steady_hit_pct =
            (after_first_cache_read as f64 / steady_total_in.max(1) as f64) * 100.0;
        let actual_cost = (grand_uncached_in as f64 * 2.0
            + grand_cache_read as f64 * 0.5
            + grand_out as f64 * 6.0)
            / 1_000_000.0;
        let uncached_cost = (grand_total_in as f64 * 2.0 + grand_out as f64 * 6.0) / 1_000_000.0;
        let saved_pct = if uncached_cost > 0.0 {
            (1.0 - actual_cost / uncached_cost) * 100.0
        } else {
            0.0
        };
        println!(
            "[TOTAL] requests={} uncached_in={} cache_read={} total_in={} overall_hit={:.1}% steady_state_hit={:.1}% out={} est_cost=${:.5} vs_uncached=${:.5} (saved {:.1}%)",
            total_requests,
            grand_uncached_in,
            grand_cache_read,
            grand_total_in,
            grand_hit_pct,
            steady_hit_pct,
            grand_out,
            actual_cost,
            uncached_cost,
            saved_pct,
        );
    }

    #[test]
    fn custom_endpoint_inherits_catalog_and_probed_context_windows() {
        let mut catalog = Catalog::builtin()
            .with_overlay_and_warnings(KEEL_APP_CATALOG_OVERLAY)
            .expect("bundled overlay parses")
            .0;
        let mut windows = std::collections::BTreeMap::new();
        windows.insert("my-local-model".to_string(), 65_536);
        let endpoint = CustomEndpoint {
            id: "custom-nw-test".to_string(),
            base_url: "https://api.neuralwatt.com/v1".to_string(),
            protocol: CustomProtocol::OpenAi,
            name: Some("NW Test".to_string()),
            models: vec![
                "qwen-3.8-27b-flex".to_string(),
                "my-local-model".to_string(),
            ],
            model_context_windows: windows,
        };
        apply_custom_endpoints(&mut catalog, &[endpoint]);

        let (_, flex) = catalog
            .find("custom-nw-test", "qwen-3.8-27b-flex")
            .expect("flex model registered");
        assert!(
            flex.context_window > 0,
            "qwen-3.8-27b-flex should inherit catalog context_window"
        );
        assert!(
            flex.max_output_tokens > 0 && flex.max_output_tokens < flex.context_window,
            "flex max_output_tokens ({}) must be bounded below context_window ({})",
            flex.max_output_tokens,
            flex.context_window
        );

        let (_, local) = catalog
            .find("custom-nw-test", "my-local-model")
            .expect("local model registered");
        assert_eq!(local.context_window, 65_536);
        assert_eq!(local.max_output_tokens, 16_384);
    }

    #[test]
    fn parse_custom_models_extracts_context_lengths() {
        let body = r#"{"data":[
            {"id":"model-a","context_length":131072},
            {"id":"model-b","max_model_len":65536},
            {"id":"model-c"},
            {"id":"lm-studio-loaded","loaded_context_length":16384,"max_context_length":131072},
            {"id":"openrouter-nested","top_provider":{"context_length":200000}},
            {"id":"anthropic-gw","max_input_tokens":200000},
            {"id":"ollama-local","num_ctx":32768}
        ]}"#;
        let (ids, windows) = parse_custom_models(body).expect("parses");
        assert_eq!(
            ids,
            vec![
                "model-a",
                "model-b",
                "model-c",
                "lm-studio-loaded",
                "openrouter-nested",
                "anthropic-gw",
                "ollama-local",
            ]
        );
        assert_eq!(windows.get("model-a"), Some(&131_072));
        assert_eq!(windows.get("model-b"), Some(&65_536));
        assert!(!windows.contains_key("model-c"));
        assert_eq!(windows.get("lm-studio-loaded"), Some(&16_384));
        assert_eq!(windows.get("openrouter-nested"), Some(&200_000));
        assert_eq!(windows.get("anthropic-gw"), Some(&200_000));
        assert_eq!(windows.get("ollama-local"), Some(&32_768));
    }

    #[test]
    fn custom_endpoint_strips_tags_clears_cross_protocol_overrides_and_respects_smaller_probed_window()
     {
        let mut catalog = base_catalog().0.clone();
        let mut windows = std::collections::BTreeMap::new();
        // Local server hosting a known model at a smaller 32K context window.
        windows.insert("anthropic/claude-sonnet-4-5:free".to_string(), 32_768);
        let endpoint = CustomEndpoint {
            id: "custom-or-test".to_string(),
            base_url: "https://openrouter.ai/api/v1".to_string(),
            protocol: CustomProtocol::OpenAi,
            name: Some("OR Test".to_string()),
            models: vec![
                "anthropic/claude-sonnet-4-5:free".to_string(),
                "qwen-3.8-27b-fp8".to_string(),
            ],
            model_context_windows: windows,
        };
        apply_custom_endpoints(&mut catalog, &[endpoint]);

        let (_, tagged) = catalog
            .find("custom-or-test", "anthropic/claude-sonnet-4-5:free")
            .expect("tagged model registered");
        assert_eq!(tagged.protocol, ProtocolId::OpenAiChat);
        assert!(tagged.path.is_none());
        assert!(!tagged.deprecated);
        // Smaller probed window wins over larger catalog window.
        assert_eq!(tagged.context_window, 32_768);
        assert!(tagged.max_output_tokens > 0 && tagged.max_output_tokens < 32_768);
        // Cross-protocol compat overrides were cleared (OpenAiChat default max_tokens_field).
        assert!(tagged.compat.supports_adaptive_thinking.is_none());

        let (_, quant) = catalog
            .find("custom-or-test", "qwen-3.8-27b-fp8")
            .expect("quantized model registered");
        assert!(
            quant.context_window > 0,
            "qwen-3.8-27b-fp8 should inherit catalog context_window"
        );
    }

    #[test]
    fn upsert_preserves_probed_context_windows_on_same_host_rename() {
        let tmp = TmpDir::new("custom-preserve-cw");
        let store = CredentialStore::at(tmp.path().join("credentials.json"));
        let catalog = base_catalog().0.clone();

        let mut windows = BTreeMap::new();
        windows.insert("local-a".to_string(), 32_768);
        let initial = CustomEndpoint {
            id: String::new(),
            base_url: "http://localhost:1234/v1".to_string(),
            protocol: CustomProtocol::OpenAi,
            name: Some("Local".to_string()),
            models: vec!["local-a".to_string()],
            model_context_windows: windows,
        };
        let created = upsert_custom_endpoint(&store, &catalog, None, &initial, None)
            .expect("initial save succeeds");
        assert_eq!(created.model_context_windows.get("local-a"), Some(&32_768));

        // Rename without re-probing (empty model_context_windows passed).
        let renamed = CustomEndpoint {
            id: created.id.clone(),
            base_url: "http://localhost:1234/v1".to_string(),
            protocol: CustomProtocol::OpenAi,
            name: Some("Local Renamed".to_string()),
            models: vec!["local-a".to_string()],
            model_context_windows: BTreeMap::new(),
        };
        let updated = upsert_custom_endpoint(&store, &catalog, Some(&created.id), &renamed, None)
            .expect("rename succeeds");
        assert_eq!(updated.model_context_windows.get("local-a"), Some(&32_768));
    }

    #[test]
    fn custom_cache_key_sets_per_chat_affinity_for_openai_custom_endpoints() {
        assert_eq!(
            custom_cache_key("custom-neuralwatt", ProtocolId::OpenAiChat, Some("chat-9")),
            Some("keel-custom-chat-9".to_string())
        );
        assert!(
            custom_cache_key(
                "custom-anthropic",
                ProtocolId::AnthropicMessages,
                Some("chat-9")
            )
            .is_none()
        );
        assert!(custom_cache_key("openai", ProtocolId::OpenAiChat, Some("chat-9")).is_none());
    }

    #[tokio::test]
    #[ignore = "hits live custom-neuralwatt API; run with --ignored --nocapture"]
    async fn custom_neuralwatt_live_multi_turn_cache_probe() {
        use futures::StreamExt;
        use std::sync::Mutex as StdMutex;

        let tmp = TmpDir::new("nw-live");
        fs::write(tmp.path().join("hello.txt"), "keel-custom-marker=77\n").unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();

        let harness = KeelHarness::keel();
        let chat_id = format!("live-nw-{}", uuid::Uuid::new_v4());
        let saved_session: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));

        let prompts = [
            "Read hello.txt and reply with only the number after '='.",
            "Add 23 to that number and reply with only the result.",
            "Double that result and reply with only the result.",
        ];

        for (turn_idx, prompt) in prompts.iter().enumerate() {
            let resume = saved_session.lock().unwrap().clone().map(NativeSessionId);
            let session_slot = Arc::clone(&saved_session);
            let spec = SessionSpec {
                cwd: tmp.path().to_path_buf(),
                model: ModelId("custom-neuralwatt/qwen-3.8-27b".to_string()),
                reasoning: None,
                resume,
                initial_text: (*prompt).to_string(),
                chat_context: None,
                sidechat_context: None,
                available_bots: None,
                team_bots: Vec::new(),
                team_dispatch: None,
                attachments: Vec::new(),
                report_session: Some(Arc::new(move |id, _path| {
                    *session_slot.lock().unwrap() = Some(id);
                })),
                report_acp_session: None,
                report_acp_card: None,
                report_usage: None,
                data_dir: Some(data_dir.clone()),
                browser_sock: None,
                browser_chat: None,
                chat_id: Some(chat_id.clone()),
                permission: PermissionMode::FullAccess,
                plan_mode: false,
                project: None,
                longer_cache: false,
                keep_cache_warm: false,
                idle_eviction_timeout_secs: None,
                scratch: false,
                allow_external_paths: false,
                bot: None,
                direct_teammate: false,
                bot_creator: false,
            };
            let (_tx, rx) = mpsc::unbounded_channel();
            let mut stream = harness
                .run(spec, RunControls { inbound: rx })
                .await
                .expect("custom-neuralwatt run starts");

            let mut reply = String::new();
            let mut step = 0usize;
            while let Some(item) = stream.next().await {
                let ev = item.expect("stream event ok");
                match ev {
                    AgentEvent::Text { delta, .. } => reply.push_str(&delta),
                    AgentEvent::Usage { usage } => {
                        step += 1;
                        let total_in = usage.input + usage.cache_read;
                        let hit_pct = if total_in > 0 {
                            (usage.cache_read as f64 / total_in as f64) * 100.0
                        } else {
                            0.0
                        };
                        println!(
                            "[nw turn {} step {}] model={} uncached_in={} cache_read={} total_in={} hit={:.1}% out={} ctx_used={:?}/{:?}",
                            turn_idx + 1,
                            step,
                            usage.model,
                            usage.input,
                            usage.cache_read,
                            total_in,
                            hit_pct,
                            usage.output,
                            usage.context_used,
                            usage.context_window,
                        );
                    }
                    AgentEvent::Done { status } => {
                        println!(
                            "[nw turn {} done] status={:?} reply={:?}",
                            turn_idx + 1,
                            status,
                            reply.trim()
                        );
                        assert!(
                            matches!(status, TurnStatus::Completed {}),
                            "nw turn {} failed: {:?}",
                            turn_idx + 1,
                            status
                        );
                    }
                    _ => {}
                }
            }
        }
    }
}
