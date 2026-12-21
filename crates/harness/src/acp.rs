//! Local ACP v1 for opted-in external chats. Keel shares selected MCP tools
//! only with bound chats. The executable runs with its own vendor policy.
mod events;
mod options;
mod tools;
mod wire;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::Stream;
use keel_proto::{AgentEvent, HarnessId, PermissionMode, TurnStatus};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::{Harness, HarnessError, Model, ModelId, ReasoningLevel, RunControls, SessionSpec};
use events::Turn;
pub use options::{AcpModelOptions, AcpOption};
use wire::{Wire, fail, inbound_id, response};

pub const ACP_AGENT_DEFAULT: &str = "agent-default";
const CHAT_LIMIT: usize = 32;
const MAX_PROMPT: usize = 128 * 1024;
const TURN_LIMIT: Duration = Duration::from_secs(15 * 60);
const CANCEL_LIMIT: Duration = Duration::from_secs(4);
const WARM_LIMIT: Duration = Duration::from_secs(15 * 60);
const CATALOG_START_LIMIT: Duration = Duration::from_secs(30);
const CATALOG_SCAN_LIMIT: Duration = Duration::from_secs(12);
const CATALOG_MODEL_LIMIT: usize = 128;
const CATALOG_PREFERRED_LIMIT: usize = 32;
const CATALOG_ROW_LIMIT: usize = 16_384;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpSession {
    pub session_id: String,
    pub protocol_version: u32,
    pub agent_name: Option<String>,
    pub agent_version: Option<String>,
}
pub type AcpSessionReport = Arc<dyn Fn(AcpSession) -> Result<(), HarnessError> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpProvider {
    Factory,
    Antigravity,
    Claude,
}

impl AcpProvider {
    fn id(self) -> HarnessId {
        match self {
            Self::Factory => HarnessId::AcpFactory,
            Self::Antigravity => HarnessId::AcpAntigravity,
            Self::Claude => HarnessId::AcpClaude,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Factory => "Factory Droid",
            Self::Antigravity => "Google Antigravity",
            Self::Claude => "Claude Code",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Factory => &["exec", "--output-format", "acp"],
            Self::Antigravity => &["acp", "--process-per-session", "--disable-telemetry"],
            Self::Claude => &[],
        }
    }

    async fn verify_launch(self, executable: &Path) -> Result<(), HarnessError> {
        // Verify the direct, signed macOS binaries before creating a vendor
        // process. Settings discovery itself remains local metadata only.
        #[cfg(target_os = "macos")]
        if let Some(team) = match self {
            Self::Factory => Some("SW6TL4V6Q5"),
            Self::Antigravity => Some("EQHXZ8M8AV"),
            Self::Claude => None,
        } {
            use std::process::Stdio;
            let requirement =
                format!("=anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
            let status = tokio::time::timeout(
                Duration::from_secs(8),
                tokio::process::Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict", "-R", &requirement])
                    .arg(executable)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .status(),
            )
            .await;
            if !matches!(status, Ok(Ok(status)) if status.success()) {
                return Err(fail(
                    "the installed executable could not be verified against the vendor's macOS signature",
                ));
            }
        }
        if self == Self::Claude {
            use std::io::Read;
            // Official standalone releases put the original CLI next to the
            // adapter. The npm entry is a script and uses the SDK's local CLI.
            let mut magic = [0u8; 4];
            std::fs::File::open(executable)
                .and_then(|mut file| file.read_exact(&mut magic))
                .map_err(|_| fail("could not inspect the installed Claude adapter"))?;
            if matches!(
                magic,
                [0xcf, 0xfa, 0xed, 0xfe]
                    | [0xfe, 0xed, 0xfa, 0xcf]
                    | [0xca, 0xfe, 0xba, 0xbe]
                    | [0xca, 0xfe, 0xba, 0xbf]
                    | [0x7f, b'E', b'L', b'F']
            ) && executable
                .parent()
                .map(|p| p.join("claude"))
                .as_deref()
                .and_then(Executable::verify)
                .is_none()
            {
                return Err(fail(
                    "keep the official Claude CLI beside the standalone ACP adapter",
                ));
            }
        }
        Ok(())
    }

    fn paths(self) -> Vec<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let programs = match self {
            Self::Factory => &["droid"][..],
            Self::Antigravity => &["agy", "antigravity"][..],
            Self::Claude => &["claude-agent-acp"][..],
        };
        let mut paths = Vec::new();
        for program in programs {
            if let Some(home) = &home {
                paths.push(home.join(".local").join("bin").join(program));
            }
            for prefix in ["/opt/homebrew/bin", "/usr/local/bin"] {
                paths.push(Path::new(prefix).join(program));
            }
        }
        if self == Self::Factory && cfg!(target_os = "macos") {
            paths.push(PathBuf::from(
                "/Applications/Factory.app/Contents/Resources/bin/droid",
            ));
        }
        paths
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Executable {
    requested: PathBuf,
    canonical: PathBuf,
    identity: (u64, u64, u64, i64, i64, i64, i64, u32),
}

impl Executable {
    #[cfg(unix)]
    fn verify(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        if !path.is_absolute() {
            return None;
        }
        let canonical = path.canonicalize().ok()?;
        let stat = canonical.metadata().ok()?;
        if !stat.is_file() || stat.mode() & 0o111 == 0 || stat.mode() & 0o6022 != 0 {
            return None;
        }
        Some(Self {
            requested: path.to_path_buf(),
            canonical,
            identity: (
                stat.dev(),
                stat.ino(),
                stat.len(),
                stat.mtime(),
                stat.mtime_nsec(),
                stat.ctime(),
                stat.ctime_nsec(),
                stat.mode(),
            ),
        })
    }

    #[cfg(not(unix))]
    fn verify(_: &Path) -> Option<Self> {
        None
    }
}

pub struct AcpHarness {
    provider: AcpProvider,
    executable: Mutex<Option<Executable>>,
    discover_missing: bool,
    catalog: AsyncMutex<()>,
    chats: Mutex<HashMap<String, Arc<Chat>>>,
}

struct Chat {
    slot: Arc<AsyncMutex<Option<Connection>>>,
    evicted: CancellationToken,
}

struct Connection {
    wire: Wire,
    cwd: PathBuf,
    agent: AcpSession,
    capabilities: Value,
    tools: tools::Bridge,
    options: Value,
}

impl Connection {
    async fn new(exe: &Path, provider: AcpProvider, cwd: PathBuf) -> Result<Self, HarnessError> {
        let mut wire = Wire::spawn(exe, provider, &cwd)?;
        let reply = wire.setup("initialize", json!({
            "protocolVersion": 1,
            "clientCapabilities": {},
            "clientInfo": { "name": "keel", "title": "Keel", "version": env!("CARGO_PKG_VERSION") }
        }), None).await?;
        if reply.get("protocolVersion").and_then(Value::as_u64) != Some(1) {
            return Err(fail("installed agent did not negotiate ACP v1"));
        }
        let agent = AcpSession {
            session_id: String::new(),
            protocol_version: 1,
            agent_name: info(reply.pointer("/agentInfo/name")),
            agent_version: info(reply.pointer("/agentInfo/version")),
        };
        Ok(Self {
            wire,
            cwd,
            agent,
            options: Value::Null,
            tools: tools::Bridge::default(),
            capabilities: reply
                .get("agentCapabilities")
                .cloned()
                .unwrap_or(Value::Null),
        })
    }

    async fn bind(&mut self, resume: Option<&str>) -> Result<(), HarnessError> {
        self.bind_with_options(resume, None).await
    }

    async fn bind_with_options(
        &mut self,
        resume: Option<&str>,
        initial: Option<Value>,
    ) -> Result<(), HarnessError> {
        let mut params = json!({"cwd":self.cwd,"mcpServers":self.tools.descriptors});
        let (method, replay) = match resume {
            None => ("session/new", None),
            Some(id) => {
                opaque(id)?;
                params["sessionId"] = json!(id);
                if self
                    .capabilities
                    .pointer("/sessionCapabilities/resume")
                    .is_some_and(Value::is_object)
                {
                    ("session/resume", None)
                } else if self
                    .capabilities
                    .get("loadSession")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    ("session/load", Some(id))
                } else {
                    return Err(fail(
                        "this agent cannot resume the saved conversation; start a new external chat",
                    ));
                }
            }
        };
        if let Some(initial) = initial {
            params["configOptions"] = initial;
        }
        let reply = self.wire.setup(method, params, replay).await?;
        self.agent.session_id = match (resume, reply.get("sessionId")) {
            (Some(id), None) => id.to_owned(),
            (Some(id), Some(Value::String(actual))) if id == actual => id.to_owned(),
            (None, Some(Value::String(id))) => opaque(id)?.to_owned(),
            _ => return Err(fail("missing or mismatched external session ID")),
        };
        self.options = reply.get("configOptions").cloned().unwrap_or(Value::Null);
        Ok(())
    }

    async fn configure(
        &mut self,
        model: &ModelId,
        thinking: Option<&ReasoningLevel>,
    ) -> Result<(), HarnessError> {
        if model.0 != ACP_AGENT_DEFAULT {
            self.select("model", &model.0, true).await?;
        }
        if let Some(thinking) = thinking.filter(|level| !level.0.is_empty()) {
            self.select("thought_level", &thinking.0, true).await?;
        }
        // Applying an effort may also change the model (or vice versa). Only
        // send after the final full snapshot confirms every explicit choice.
        self.confirm_selected(model, thinking)
    }

    fn confirm_selected(
        &self,
        model: &ModelId,
        thinking: Option<&ReasoningLevel>,
    ) -> Result<(), HarnessError> {
        if model.0 != ACP_AGENT_DEFAULT
            && !options::parse(&self.options, "model")?.is_some_and(|o| o.confirms(&model.0))
        {
            return Err(fail("the agent did not confirm the requested model"));
        }
        if let Some(level) = thinking.filter(|level| !level.0.is_empty()) {
            if !options::parse(&self.options, "thought_level")?
                .is_some_and(|o| o.confirms(&level.0))
            {
                return Err(fail(
                    "the agent did not confirm the requested reasoning level",
                ));
            }
        }
        Ok(())
    }

    async fn select(
        &mut self,
        category: &str,
        value: &str,
        recheck: bool,
    ) -> Result<(), HarnessError> {
        opaque(value)?;
        let option = options::parse(&self.options, category)?
            .filter(|option| option.offers(value))
            .ok_or_else(|| fail("the requested model or reasoning level was not advertised"))?;
        if !recheck && option.confirms(value) {
            return Ok(());
        }
        let reply = self
            .wire
            .setup(
                "session/set_config_option",
                json!({
                    "sessionId": self.agent.session_id, "configId": option.id, "value": value
                }),
                Some(&self.agent.session_id),
            )
            .await?;
        let opts = reply.get("configOptions").cloned().unwrap_or(Value::Null);
        if !options::parse(&opts, category)?.is_some_and(|o| o.confirms(value)) {
            return Err(fail(
                "the agent did not confirm the requested model or reasoning level",
            ));
        }
        self.options = opts;
        Ok(())
    }

    async fn read_model_options(
        &mut self,
        model: Option<&ModelId>,
    ) -> Result<AcpModelOptions, HarnessError> {
        let model = model.filter(|model| model.0 != ACP_AGENT_DEFAULT);
        if self
            .capabilities
            .pointer("/sessionCapabilities/options")
            .is_some_and(Value::is_object)
        {
            let response = self
                .wire
                .setup("session/options", json!({"cwd":self.cwd}), None)
                .await?;
            self.options = response
                .get("configOptions")
                .cloned()
                .unwrap_or(Value::Null);
            if let Some(model) = model {
                let option = options::parse(&self.options, "model")?
                    .filter(|option| option.offers(&model.0))
                    .ok_or_else(|| fail("the requested model was not advertised"))?;
                if !option.confirms(&model.0) {
                    // V1 session/options can describe current defaults, not a
                    // hypothetical chosen model. Use a disposable setup only
                    // when the user asks for that model's dependent choices.
                    self.bind_with_options(
                        None,
                        Some(json!([{
                            "configId":option.id, "value":model.0
                        }])),
                    )
                    .await?;
                    self.confirm_selected(model, None)?;
                }
            }
        } else {
            self.bind(None).await?;
            if let Some(model) = model {
                self.select("model", &model.0, false).await?;
            }
        }
        options::report(&self.options)
    }

    /// Populate independent model rows from the selected session's own config
    /// snapshot. A group in the model picker is display hierarchy, not a
    /// declaration of common effort values for every entry in that group.
    async fn warm_model_options(
        &mut self,
        base: AcpModelOptions,
        preferred: &[ModelId],
        emit: &mut (dyn FnMut(Option<String>, AcpModelOptions) + Send),
        take_priority: &(dyn Fn() -> Option<ModelId> + Send + Sync),
    ) -> bool {
        emit(None, base.clone());
        let mut rows = base.models.len() + base.reasoning.len();
        let offered: HashSet<_> = base.models.iter().map(|model| model.id.as_str()).collect();
        let mut seen = HashSet::new();
        let mut targets: VecDeque<String> = preferred
            .iter()
            .take(CATALOG_PREFERRED_LIMIT)
            .map(|model| model.0.as_str())
            .chain(base.models.iter().map(|model| model.id.as_str()))
            .filter(|id| offered.contains(*id) && seen.insert(*id))
            .take(CATALOG_MODEL_LIMIT)
            .map(str::to_owned)
            .collect();
        let mut probed = HashSet::new();

        // The base report is evidence only for the current model. Even an
        // empty effort list is authoritative for that model, not its siblings.
        if let Some(current) = base.current_model.as_ref()
            && rows + base.models.len() + base.reasoning.len() <= CATALOG_ROW_LIMIT
        {
            rows += base.models.len() + base.reasoning.len();
            probed.insert(current.clone());
            emit(Some(current.clone()), base.clone());
        }

        let deadline = tokio::time::Instant::now() + CATALOG_SCAN_LIMIT;
        for _ in probed.len()..CATALOG_MODEL_LIMIT {
            if rows + base.models.len() > CATALOG_ROW_LIMIT {
                break;
            }
            // An exact picker choice can move ahead of the background walk.
            // Unoffered or duplicate IDs cannot trigger an ACP request.
            let target = take_priority()
                .map(|model| model.0)
                .filter(|id| offered.contains(id.as_str()) && !probed.contains(id))
                .or_else(|| {
                    while let Some(id) = targets.pop_front() {
                        if !probed.contains(&id) {
                            return Some(id);
                        }
                    }
                    None
                });
            let Some(target) = target else {
                break;
            };
            probed.insert(target.clone());
            let result = tokio::time::timeout_at(deadline, async {
                if self.agent.session_id.is_empty() {
                    // session/options only describes defaults. Bind one
                    // disposable session before changing any current value.
                    self.bind(None).await?;
                }
                self.select("model", &target, false).await?;
                let options = options::report(&self.options)?;
                if options.current_model.as_deref() != Some(target.as_str())
                    || options.models.len() != offered.len()
                    || options
                        .models
                        .iter()
                        .any(|row| !offered.contains(row.id.as_str()))
                {
                    return Err(fail("the model catalog changed during discovery"));
                }
                Ok(options)
            })
            .await;
            // Do not issue a second request after timeout/protocol failure:
            // the prior response might still be in flight. Dropping the wire
            // terminates the owning process. Keep only confirmed snapshots.
            let Ok(Ok(options)) = result else {
                return false;
            };
            rows += options.models.len() + options.reasoning.len();
            if rows > CATALOG_ROW_LIMIT {
                break;
            }
            emit(Some(target), options);
        }
        true
    }

    async fn close_discovery(&mut self) {
        if !self.agent.session_id.is_empty()
            && self
                .capabilities
                .pointer("/sessionCapabilities/close")
                .is_some_and(Value::is_object)
        {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                self.wire.setup(
                    "session/close",
                    json!({"sessionId":self.agent.session_id}),
                    Some(&self.agent.session_id),
                ),
            )
            .await;
        }
        // Wire Drop also closes/reaps the owned process if no close RPC exists.
    }
}

fn info(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| opaque(s).is_ok())
        .map(str::to_owned)
}

fn opaque(id: &str) -> Result<&str, HarnessError> {
    if id.is_empty() || id.len() > 256 || id.chars().any(|c| c.is_control()) {
        return Err(fail("invalid external identifier"));
    }
    Ok(id)
}

fn disposable_catalog_dir(cwd: &Path) -> Result<PathBuf, HarnessError> {
    let cwd = canonical_dir(cwd)?;
    if !std::fs::read_dir(&cwd)
        .ok()
        .is_some_and(|mut entries| entries.next().is_none())
    {
        return Err(fail(
            "model discovery requires an empty disposable workspace",
        ));
    }
    Ok(cwd)
}

fn canonical_dir(cwd: &Path) -> Result<PathBuf, HarnessError> {
    if !cwd.is_absolute() {
        return Err(fail("the workspace needs one verified local folder"));
    }
    cwd.canonicalize()
        .ok()
        .filter(|p| p.is_dir() && p.to_str().is_some())
        .ok_or_else(|| fail("the local workspace folder is unavailable"))
}

impl AcpHarness {
    pub fn new(provider: AcpProvider, path: Option<PathBuf>) -> Self {
        Self {
            provider,
            executable: Mutex::new(path.as_deref().and_then(Executable::verify)),
            discover_missing: false,
            catalog: AsyncMutex::new(()),
            chats: Mutex::new(HashMap::new()),
        }
    }

    /// No process, login, updater, shell, or ambient PATH lookup for discovery.
    /// A refresh may see a newly installed vendor; a pinned executable changing
    /// in place is deliberately distinct from an installation appearing.
    pub fn discover(provider: AcpProvider) -> Self {
        Self {
            provider,
            executable: Mutex::new(None),
            discover_missing: true,
            catalog: AsyncMutex::new(()),
            chats: Mutex::new(HashMap::new()),
        }
    }

    fn verified_executable(&self) -> Result<PathBuf, HarnessError> {
        let mut known = self.executable.lock().unwrap_or_else(|e| e.into_inner());
        if known.is_none() && self.discover_missing {
            *known = self
                .provider
                .paths()
                .into_iter()
                .find_map(|p| Executable::verify(&p));
        }
        let Some(expected) = &*known else {
            return Err(fail("install the vendor's external ACP executable first"));
        };
        if Executable::verify(&expected.requested).as_ref() != Some(expected) {
            return Err(fail(
                "the external executable changed; reopen Keel to rediscover it",
            ));
        }
        Ok(expected.canonical.clone())
    }

    /// An explicit local compatibility diagnostic. Does not create a session,
    /// route a prompt or run auth/status (which an agent may implement remotely).
    pub async fn probe_initialize(&self, cwd: &Path) -> Result<AcpSession, HarnessError> {
        let exe = self.verified_executable()?;
        self.provider.verify_launch(&exe).await?;
        let connection = Connection::new(&exe, self.provider, canonical_dir(cwd)?).await?;
        Ok(connection.agent)
    }

    fn clear_chat(&self, key: &str) {
        let mut chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(chat) = chats.get(key) {
            chat.evicted.cancel();
            if chat.slot.try_lock().is_err() {
                // Do not allow a second child to race the previous group's teardown.
                return;
            }
        }
        chats.remove(key);
    }
}

type Event = Result<AgentEvent, HarnessError>;
type EventStream = Pin<Box<dyn Stream<Item = Event> + Send>>;

#[async_trait]
impl Harness for AcpHarness {
    fn permission_modes(&self) -> &'static [PermissionMode] {
        &[PermissionMode::Ask, PermissionMode::FullAccess]
    }

    fn id(&self) -> HarnessId {
        self.provider.id()
    }
    fn display_name(&self) -> &str {
        self.provider.label()
    }
    fn installed(&self) -> bool {
        self.verified_executable().is_ok()
    }
    fn executable(&self) -> Option<PathBuf> {
        self.verified_executable().ok()
    }
    // A version is not known until initialize runs; do not launch at boot.
    fn version(&self) -> &str {
        ""
    }
    fn deterministic_turn_end(&self) -> bool {
        true
    }
    fn description(&self) -> &'static str {
        "Runs the installed vendor agent with its own access and approvals."
    }
    fn evict_chat(&self, chat_id: &str) {
        let prefix = format!("{chat_id}:bot:");
        let keys: Vec<_> = self
            .chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .filter(|key| *key == chat_id || key.starts_with(&prefix))
            .cloned()
            .collect();
        for key in keys {
            self.clear_chat(&key);
        }
    }
    fn evict_all(&self) {
        let keys = self
            .chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for key in keys {
            self.clear_chat(&key);
        }
    }

    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        if !self.installed() {
            return Ok(Vec::new());
        }
        Ok(vec![Model {
            id: ModelId(ACP_AGENT_DEFAULT.into()),
            name: "Agent default".into(),
        }])
    }

    async fn reasoning_levels(&self, _: &ModelId) -> Result<Vec<ReasoningLevel>, HarnessError> {
        Ok(Vec::new())
    }

    async fn acp_model_options(
        &self,
        cwd: &Path,
        model: Option<&ModelId>,
    ) -> Result<AcpModelOptions, HarnessError> {
        let cwd = disposable_catalog_dir(cwd)?;
        let _catalog = self
            .catalog
            .try_lock()
            .map_err(|_| fail("model discovery is already running"))?;
        let exe = self.verified_executable()?;
        self.provider.verify_launch(&exe).await?;
        let mut conn = Connection::new(&exe, self.provider, cwd).await?;
        let result = conn.read_model_options(model).await;
        conn.close_discovery().await;
        result.map(|mut options| {
            options.include_documented_context(self.provider);
            options
        })
    }

    async fn acp_warm_model_options(
        &self,
        cwd: &Path,
        preferred: &[ModelId],
        publish: &(dyn for<'a> Fn(Option<String>, &'a AcpModelOptions) + Send + Sync),
        take_priority: &(dyn Fn() -> Option<ModelId> + Send + Sync),
    ) -> Result<Vec<(Option<String>, AcpModelOptions)>, HarnessError> {
        let cwd = disposable_catalog_dir(cwd)?;
        let _catalog = self
            .catalog
            .try_lock()
            .map_err(|_| fail("model discovery is already running"))?;
        let (mut connection, base) = tokio::time::timeout(CATALOG_START_LIMIT, async {
            let exe = self.verified_executable()?;
            self.provider.verify_launch(&exe).await?;
            let mut connection = Connection::new(&exe, self.provider, cwd).await?;
            let base = connection.read_model_options(None).await?;
            Ok::<_, HarnessError>((connection, base))
        })
        .await
        .map_err(|_| fail("model discovery timed out"))??;
        let mut batch = Vec::new();
        let idle = connection
            .warm_model_options(
                base,
                preferred,
                &mut |key, mut options| {
                    options.include_documented_context(self.provider);
                    publish(key.clone(), &options);
                    batch.push((key, options));
                },
                take_priority,
            )
            .await;
        if idle {
            connection.close_discovery().await;
        }
        Ok(batch)
    }

    async fn run(
        &self,
        spec: SessionSpec,
        controls: RunControls,
    ) -> Result<EventStream, HarnessError> {
        let cwd = canonical_dir(&spec.cwd)?;
        if spec.plan_mode
            || !self.permission_modes().contains(&spec.permission)
            || spec.allow_external_paths
            || spec.bot.is_some()
            || !spec.team_bots.is_empty()
            || spec.sidechat_context.is_some()
            || spec.team_dispatch.is_some()
            || spec.available_bots.is_some()
        {
            return Err(fail(
                "this external agent supports only an ordinary, single-workspace chat",
            ));
        }
        if let Some(project) = &spec.project {
            if project.roots.len() != 1 || canonical_dir(Path::new(&project.roots[0].1))? != cwd {
                return Err(fail(
                    "external chats do not support additional workspace folders",
                ));
            }
        }
        if spec.attachments.len() > keel_proto::MAX_ATTACHMENTS_PER_MESSAGE {
            return Err(fail("too many images"));
        }
        if (spec.initial_text.trim().is_empty() && spec.attachments.is_empty())
            || spec.initial_text.len() + spec.chat_context.as_deref().map_or(0, str::len)
                > MAX_PROMPT
        {
            return Err(fail(
                "external-agent prompt is empty or exceeds the size limit",
            ));
        }
        let key = opaque(
            spec.chat_id
                .as_deref()
                .ok_or_else(|| fail("external chats require a stable ID"))?,
        )?
        .to_owned();
        if spec.report_acp_session.is_none() {
            return Err(fail("external chat storage is unavailable"));
        }
        let exe = self.verified_executable()?;
        let provider = self.provider;
        let (guard, evicted) = {
            let mut chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
            // Evicted active slots are retained until the owner releases its child.
            chats.retain(|_, chat| match chat.slot.try_lock() {
                Ok(slot) => !chat.evicted.is_cancelled() && slot.is_some(),
                Err(_) => true,
            });
            if chats.len() >= CHAT_LIMIT && !chats.contains_key(&key) {
                return Err(fail("too many open external chats; close one first"));
            }
            let chat = chats.entry(key).or_insert_with(|| {
                Arc::new(Chat {
                    slot: Arc::new(AsyncMutex::new(None)),
                    evicted: CancellationToken::new(),
                })
            });
            if chat.evicted.is_cancelled() {
                return Err(fail("the previous external process is still stopping"));
            }
            let guard = chat
                .slot
                .clone()
                .try_lock_owned()
                .map_err(|_| fail("this external chat already has an active turn"))?;
            (guard, chat.evicted.clone())
        };
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(run_chat(
            guard, evicted, exe, provider, cwd, spec, controls, tx,
        ));
        Ok(Box::pin(futures::stream::unfold(rx, |mut rx| async {
            rx.recv().await.map(|event| (event, rx))
        })))
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_chat(
    mut guard: tokio::sync::OwnedMutexGuard<Option<Connection>>,
    evicted: CancellationToken,
    exe: PathBuf,
    provider: AcpProvider,
    cwd: PathBuf,
    spec: SessionSpec,
    controls: RunControls,
    tx: mpsc::Sender<Event>,
) {
    let mut current = guard.take();
    let result = tokio::select! {
        biased;
        _ = evicted.cancelled() => return,
        _ = tx.closed() => return,
        result = drive(&mut current, &exe, provider, cwd, spec, controls, &tx) => result,
    };
    if matches!(result, Ok(TurnStatus::Completed {})) {
        *guard = current.take();
        let owner = tokio::sync::OwnedMutexGuard::mutex(&guard).clone();
        tokio::spawn(async move {
            tokio::time::sleep(WARM_LIMIT).await;
            if let Ok(mut guard) = owner.try_lock_owned() {
                if guard
                    .as_ref()
                    .is_some_and(|conn| conn.wire_idle_long_enough())
                {
                    guard.take();
                }
            }
        });
    }
    drop(current);
    drop(guard);
    let status = result.unwrap_or_else(|error| TurnStatus::Errored {
        message: error.to_string(),
    });
    let _ = tx.send(Ok(AgentEvent::Done { status })).await;
}

impl Connection {
    fn wire_idle_long_enough(&self) -> bool {
        self.wire.last_write().elapsed() >= WARM_LIMIT
    }
}

async fn prompt_blocks(
    spec: &SessionSpec,
    capabilities: &Value,
) -> Result<Vec<Value>, HarnessError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use tokio::io::AsyncReadExt;

    if !spec.attachments.is_empty()
        && capabilities
            .pointer("/promptCapabilities/image")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(fail("image prompts are unsupported"));
    }
    let mut blocks = Vec::new();
    if spec.bot_creator {
        blocks.push(json!({"type":"text","text":format!(
            "{}\nUse the connected keel-team tools. If unavailable, explain that Team management needs built-in tools enabled. Never claim a change without a successful tool result.",
            crate::native::DR_KEELEE_SYSTEM_PROMPT
        )}));
    }
    if let Some(context) = &spec.chat_context {
        blocks.push(json!({"type":"text","text":context}));
    }
    if !spec.initial_text.is_empty() {
        blocks.push(json!({"type":"text","text":spec.initial_text}));
    }
    for image in &spec.attachments {
        let mut bytes = Vec::new();
        let file = tokio::fs::File::open(&image.path)
            .await
            .map_err(|_| fail("image unavailable"))?;
        file.take(keel_proto::MAX_ATTACHMENT_VISION_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| fail("cannot read image"))?;
        if bytes.is_empty() || bytes.len() as u64 > keel_proto::MAX_ATTACHMENT_VISION_BYTES {
            return Err(fail("image is empty or too large"));
        }
        blocks.push(json!({"type":"image","mimeType":image.mime,"data":STANDARD.encode(bytes)}));
    }
    Ok(blocks)
}

async fn drive(
    conn: &mut Option<Connection>,
    exe: &Path,
    provider: AcpProvider,
    cwd: PathBuf,
    spec: SessionSpec,
    mut controls: RunControls,
    tx: &mpsc::Sender<Event>,
) -> Result<TurnStatus, HarnessError> {
    let mut permission = spec.permission;
    let expected = spec.resume.as_ref().map(|id| id.0.as_str());
    {
        let setup = async {
            let selection = tools::Selection::read(&spec, provider)?;
            if conn
                .as_ref()
                .is_some_and(|current| current.tools.selection != selection)
            {
                // ACP receives its servers at bind time. Rebind the saved conversation
                // when sharing changes instead of retaining stale tool connections.
                *conn = None;
            }
            if let Some(current) = conn.as_ref() {
                if current.cwd != cwd || Some(current.agent.session_id.as_str()) != expected {
                    return Err(fail(
                        "external conversation does not match the saved chat and workspace",
                    ));
                }
            } else {
                provider.verify_launch(exe).await?;
                let mut connection = Connection::new(exe, provider, cwd).await?;
                connection.tools = tools::Bridge::start(selection, &spec)?;
                connection.bind(expected).await?;
                *conn = Some(connection);
            }
            let connection = conn.as_mut().ok_or_else(|| fail("agent is unavailable"))?;
            let report = spec
                .report_acp_session
                .as_ref()
                .ok_or_else(|| fail("external chat storage is unavailable"))?;
            // Scope and host persistence must be confirmed before any prompt.
            report(connection.agent.clone())?;
            connection
                .configure(&spec.model, spec.reasoning.as_ref())
                .await?;
            Ok::<_, HarnessError>(())
        };
        tokio::pin!(setup);
        loop {
            tokio::select! {
                biased;
                msg = controls.inbound.recv() => match msg {
                    Some(crate::ControlMsg::Interrupt) | None => return Ok(TurnStatus::Interrupted {}),
                    Some(crate::ControlMsg::SetPermission(mode)) => permission = mode,
                    _ => continue,
                },
                res = &mut setup => { res?; break; }
            }
        }
    } // Release the setup future’s mutable borrow before the prompt.
    let conn = conn.as_mut().ok_or_else(|| fail("agent is unavailable"))?;
    let mut prompt = prompt_blocks(&spec, &conn.capabilities).await?;
    if let Some(hint) = conn.tools.hint.take() {
        prompt.insert(0, json!({"type":"text","text":format!("{hint}\n\n")}));
    }
    while let Ok(message) = controls.inbound.try_recv() {
        match message {
            crate::ControlMsg::Interrupt => return Ok(TurnStatus::Interrupted {}),
            crate::ControlMsg::SetPermission(mode) => permission = mode,
            _ => {}
        }
    }
    if controls.inbound.is_closed() {
        return Ok(TurnStatus::Interrupted {});
    }
    conn.tools.begin_turn(spec.report_acp_card.clone());
    let id = conn
        .wire
        .request(
            "session/prompt",
            json!({
                "sessionId": conn.agent.session_id, "prompt": prompt
            }),
        )
        .await?;
    let result = run_turn(
        conn,
        provider,
        id,
        controls,
        tx,
        permission,
        (&spec.model, spec.reasoning.as_ref()),
    )
    .await;
    conn.tools.end_turn();
    result
}

async fn run_turn(
    conn: &mut Connection,
    provider: AcpProvider,
    id: u64,
    mut controls: RunControls,
    tx: &mpsc::Sender<Event>,
    mut permission: PermissionMode,
    requested: (&ModelId, Option<&ReasoningLevel>),
) -> Result<TurnStatus, HarnessError> {
    use crate::ControlMsg;
    let mut turn = Turn::new(provider.label());
    let session = conn.agent.session_id.clone();
    let until = tokio::time::sleep(TURN_LIMIT);
    tokio::pin!(until);
    let mut canceled_at = None;
    loop {
        tokio::select! {
            biased;
            message = controls.inbound.recv(), if canceled_at.is_none() => match message {
                Some(ControlMsg::Interrupt) | None => {
                    conn.tools.end_turn();
                    turn.cancel_permissions(&mut conn.wire).await?;
                    conn.wire.notify("session/cancel", json!({"sessionId":session})).await?;
                    canceled_at = Some(tokio::time::Instant::now());
                }
                Some(ControlMsg::Answer { answers }) => turn.answer(&mut conn.wire, answers).await?,
                Some(ControlMsg::SetPermission(mode)) => permission = mode,
                _ => {}
            },
            _ = async {
                if let Some(at) = canceled_at {
                    tokio::time::sleep_until(at + CANCEL_LIMIT).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => return Err(fail("the process was stopped locally without a confirmed cancellation; external effects may be incomplete")),
            _ = &mut until => return Err(fail("the turn timed out; inspect any external effects before trying again")),
            next = conn.wire.next() => {
                let frame = next?;
                turn.count_frame()?;
                if let Some(method) = frame.get("method").and_then(Value::as_str) {
                    let params = frame.get("params").unwrap_or(&Value::Null);
                    if let Some(request_id) = inbound_id(&frame)? {
                        if method == "session/request_permission"
                            && params.get("sessionId").and_then(Value::as_str) == Some(&session)
                            && canceled_at.is_none()
                        {
                            turn.permission(&mut conn.wire, request_id, params, tx, permission).await?;
                        } else {
                            conn.wire.deny(method, request_id).await?;
                        }
                    } else if method == "session/update" {
                        if params.get("sessionId").and_then(Value::as_str) != Some(&session) {
                            return Err(fail("agent sent updates for a different external conversation"));
                        }
                        if canceled_at.is_none() {
                            let update = params.get("update").ok_or_else(|| fail("invalid session update"))?;
                            if update.get("sessionUpdate").and_then(Value::as_str) == Some("config_option_update") {
                                conn.options = update.get("configOptions").cloned().unwrap_or(Value::Null);
                                if conn.confirm_selected(requested.0, requested.1).is_err() {
                                    turn.cancel_permissions(&mut conn.wire).await?;
                                    conn.wire.notify("session/cancel", json!({"sessionId":session})).await?;
                                    return Err(fail("agent changed an explicit model or reasoning setting during the turn; Keel did not retry"));
                                }
                            } else {
                                turn.update(update, tx).await?;
                            }
                        }
                    }
                } else {
                    let result = response(&frame, id, "session/prompt")?;
                    turn.cancel_permissions(&mut conn.wire).await?;
                    return match (canceled_at.is_some(), result.get("stopReason").and_then(Value::as_str)) {
                        (_, Some("cancelled")) => Ok(TurnStatus::Interrupted {}),
                        (true, _) => Err(fail("agent ended without confirming cancellation; external effects may be incomplete")),
                        (_, Some("end_turn")) if turn.all_tools_settled() => Ok(TurnStatus::Completed {}),
                        (_, Some("end_turn")) => Err(fail("agent ended with an unfinished tool; external effects may be incomplete")),
                        (_, Some("refusal")) => Err(fail("agent refused to complete the turn")),
                        (_, Some("max_tokens" | "max_turn_requests")) => Err(fail("agent reached a limit before completing the turn")),
                        _ => Err(fail("agent did not supply a recognized turn outcome")),
                    };
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
