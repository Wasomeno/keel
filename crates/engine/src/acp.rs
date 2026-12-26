//! Engine-side policy and persistence for external ACP chats.
//!
//! External agents own their catalog, credentials and tools. Keel may select
//! advertised options and share enabled tools in a bound chat. Catalog probes stay isolated.

use super::*;
use keel_harness::{ACP_AGENT_DEFAULT, AcpModelOptions};
use keel_proto::question::OptionRole;
use std::time::Instant;

mod catalog;
pub(crate) use catalog::Catalogs;

#[derive(serde::Deserialize)]
struct CatalogRequest {
    harness: String,
    chat_id: Option<String>,
    model: Option<String>,
    #[serde(default)]
    warm: bool,
}

#[derive(Serialize)]
struct CachedCatalog {
    #[serde(flatten)]
    options: AcpModelOptions,
    known: bool,
    updated_at_ms: Option<i64>,
}

pub(super) struct Participant<'a> {
    pub harness_id: HarnessId,
    pub model: &'a str,
    pub effort: &'a str,
    pub bots: &'a keel_proto::bots::BotsStore,
    pub dm: Option<&'a keel_proto::bots::Bot>,
    pub target: Option<&'a keel_proto::bots::Bot>,
    pub bots_requested: bool,
    pub handoff: bool,
}

struct CatalogScratch(PathBuf);

impl CatalogScratch {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("keel-acp-options-{}", Uuid::new_v4()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for CatalogScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn model_or_default(model: &str) -> &str {
    if model.is_empty() {
        ACP_AGENT_DEFAULT
    } else {
        model
    }
}

fn valid_option_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
}

fn valid_options(model: &str, reasoning: &str) -> bool {
    let model = model_or_default(model);
    valid_option_id(model)
        && (reasoning.is_empty() || (model != ACP_AGENT_DEFAULT && valid_option_id(reasoning)))
}

fn external_workspace(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    path.is_absolute()
        .then(|| path.canonicalize().ok())
        .flatten()
        .filter(|path| path.is_dir() && path.to_str().is_some())
}

// Preserve pre-switch DM bindings and give each additional agent its own key.
fn dm_key(state: &State, chat: &str, harness: HarnessId) -> Result<String, EngineError> {
    Ok(match state.store.acp_binding(chat)? {
        Some(saved) if saved.harness != harness.as_str() => {
            format!("{chat}:bot:dm:{}", harness.as_str())
        }
        _ => chat.to_string(),
    })
}

fn check_saved_workspace(
    state: &State,
    chat_id: &str,
    harness: HarnessId,
    path: &str,
) -> Result<(), EngineError> {
    let cwd = external_workspace(path)
        .ok_or_else(|| EngineError::Harness("external chat workspace is unavailable".into()))?;
    let binding = state.store.acp_binding(chat_id)?;
    if binding.as_ref().is_some_and(|saved| {
        saved.harness != harness.as_str() || cwd.to_str() != Some(saved.cwd.as_str())
    }) {
        return Err(EngineError::Harness(
            "external session does not match this chat's agent and workspace".into(),
        ));
    }
    Ok(())
}

fn clean_catalog(mut options: AcpModelOptions) -> AcpModelOptions {
    let safe_name = |name: &str| {
        !name.trim().is_empty()
            && name.chars().count() <= 240
            && !name.chars().any(char::is_control)
    };
    options.models.retain(|choice| {
        valid_option_id(&choice.id) && choice.id != ACP_AGENT_DEFAULT && safe_name(&choice.name)
    });
    options
        .reasoning
        .retain(|choice| valid_option_id(&choice.id) && safe_name(&choice.name));
    options.current_model = options
        .current_model
        .filter(|id| options.models.iter().any(|row| &row.id == id));
    if options.current_model.is_none() {
        options.reasoning.clear();
    }
    options.current_reasoning = options
        .current_reasoning
        .filter(|id| options.reasoning.iter().any(|row| &row.id == id));
    options
}

impl Engine {
    // Only the host-owned UI server reports cards. ACP events remain untrusted.
    pub(super) fn store_acp_card(
        &self,
        chat_id: &str,
        run_id: &str,
        spec: &Value,
    ) -> Result<(), String> {
        let (direct, workspace) = {
            let state = self.lock();
            let run = state.live_run(chat_id, run_id).filter(|r| !r.interrupt_sent)
                .ok_or("This turn has ended")?;
            if run.direct_teammate || run.bot_id.is_some() {
                (run.direct_teammate, Some(state.store.session(chat_id).ok_or("Missing conversation")?.view().meta.cwd.clone()))
            } else if run.harness_id.is_external() {
                (false, None)
            } else {
                return Err("No teammate owns this delivery".into());
            }
        };
        let sections = spec["sections"].as_array().into_iter().flatten();
        for card in std::iter::once(spec).chain(sections) {
            if card["component"] != "model" {
                continue;
            }
            let board =
                keel_proto::modeling::board_dir(&compute_data_dir(&self.inner.profile), chat_id)
                    .and_then(|p| p.canonicalize().ok())
                    .ok_or("No model for this chat")?;
            let path = std::path::Path::new(card["path"].as_str().unwrap_or(""));
            let hash = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("render-"))
                .and_then(|s| s.strip_suffix(".png"));
            if workspace.is_some() && (!path.is_file()
                || path.canonicalize().ok().as_deref() != Some(path)
                || !board.join(keel_proto::modeling::STATE_FILE).is_file())
            {
                return Err("Save a 3D scene and render it in this chat first.".into());
            }
            if path.parent() != Some(board.as_path())
                || !hash.is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err("Use the preview path returned by model_preview in this chat".into());
            }
        }
        let prepared = workspace.as_ref()
            .map(|cwd| teammate_delivery::prepare(Path::new(cwd), spec, direct))
            .transpose()?;
        let spec = prepared.as_ref().unwrap_or(spec);
        let mut state = self.lock();
        if !state
            .live_run(chat_id, run_id)
            .is_some_and(|run| (workspace.is_some() || run.harness_id.is_external()) && !run.interrupt_sent)
        {
            return Err("This turn has ended".into());
        }
        let now = self.now();
        self.flush_folds(&mut state, chat_id, now, true);
        let message_id = self.assistant_message(&mut state, chat_id, run_id, now);
        self.store_ui_card(&state, chat_id, run_id, &message_id, spec)?;
        state.dirty = true;
        self.push_message(&state, chat_id, &message_id);
        Ok(())
    }

    pub(super) fn check_acp_selection(
        &self,
        harness: HarnessId,
        model: &str,
        reasoning: &str,
    ) -> Result<(), EngineError> {
        if !valid_options(model, reasoning) {
            return Err(EngineError::BadParams(
                "invalid external model or effort identifier".into(),
            ));
        }
        let model = model_or_default(model);
        if model == ACP_AGENT_DEFAULT
            || self
                .inner
                .acp_catalogs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .permits(harness, model, reasoning)
        {
            Ok(())
        } else {
            Err(EngineError::BadParams(
                "open this agent's model list and select a currently advertised model and effort"
                    .into(),
            ))
        }
    }

    pub(super) fn set_acp_options(
        &self,
        chat_id: &str,
        harness: HarnessId,
        model: &str,
        reasoning: &str,
    ) -> Result<(), EngineError> {
        let now = self.now();
        let mut state = self.lock();
        let doc = state
            .store
            .session(chat_id)
            .ok_or(EngineError::UnknownChat)?;
        let meta = doc.view().meta;
        if meta.host_device != self.inner.device_id {
            return Err(EngineError::NotHost);
        }
        if parse_harness(&meta.harness) != Some(harness) {
            return Err(unsupported_acp_options());
        }
        // An older client omitting options must not reset an explicit model.
        let current = model_or_default(&meta.model);
        let reasoning = if current == model && reasoning.is_empty() {
            meta.reasoning.as_str()
        } else {
            reasoning
        };
        if (model.is_empty() && reasoning.is_empty())
            || (current == model && meta.reasoning == reasoning)
        {
            return Ok(());
        }
        if state.has_live(chat_id) {
            return Err(EngineError::BadParams(
                "finish the active turn, then select an advertised external model".into(),
            ));
        }
        if model_or_default(model) == ACP_AGENT_DEFAULT {
            return Err(EngineError::BadParams(
                "select a concrete model advertised by this agent".into(),
            ));
        }
        let key = if self.bots().is_bot_chat(chat_id) {
            dm_key(&state, chat_id, harness)?
        } else {
            chat_id.to_owned()
        };
        check_saved_workspace(&state, &key, harness, &meta.cwd)?;
        self.check_acp_selection(harness, model, reasoning)?;
        doc.set_options(model, reasoning)?;
        state
            .store
            .registry()
            .set_chat_model(chat_id, model, reasoning)?;
        state.dirty = true;
        save(&mut state, now, false, self.inner.compaction_bytes)?;
        self.push_registry_chat(&state, chat_id);
        Ok(())
    }

    fn acp_catalog_request(
        &self,
        params: &Value,
    ) -> Result<(CatalogRequest, Arc<dyn Harness>), EngineError> {
        // Older clients include the new-session draft cwd. It is not used or
        // resolved: browsing always uses private, disposable CatalogScratch.
        let params: CatalogRequest = serde_json::from_value(params.clone())
            .map_err(|_| EngineError::BadParams("bad params".into()))?;
        let harness = parse_harness(&params.harness)
            .filter(|harness| harness.is_external())
            .ok_or_else(|| EngineError::BadParams("unknown external agent".into()))?;
        if params
            .model
            .as_deref()
            .is_some_and(|model| !valid_option_id(model) || model == ACP_AGENT_DEFAULT)
        {
            return Err(EngineError::BadParams(
                "invalid external model identifier".into(),
            ));
        }
        if let Some(chat_id) = &params.chat_id {
            let doc = self
                .ensure_session(chat_id)
                .ok_or(EngineError::UnknownChat)?;
            let meta = doc.view().meta;
            if meta.host_device != self.inner.device_id {
                return Err(EngineError::NotHost);
            }
            if parse_harness(&meta.harness) != Some(harness) {
                return Err(EngineError::BadParams(
                    "this chat uses a different agent".into(),
                ));
            }
            let state = self.lock();
            let key = if self.bots().is_bot_chat(chat_id) {
                dm_key(&state, chat_id, harness)?
            } else {
                chat_id.to_owned()
            };
            check_saved_workspace(&state, &key, harness, &meta.cwd)?;
        }
        let driver = self
            .inner
            .harnesses
            .iter()
            .find(|h| h.id() == harness && h.installed())
            .cloned()
            .ok_or_else(|| EngineError::Harness("external agent is not installed".into()))?;
        Ok((params, driver))
    }

    pub(super) fn rpc_cached_acp_models(&self, id: &str, params: &Value) -> String {
        let (params, driver) = match self.acp_catalog_request(params) {
            Ok(success) => success,
            Err(err) => return engine_failure(id, err),
        };
        let cached = self
            .inner
            .acp_catalogs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .cached(driver.id(), params.model.as_deref());
        let (options, updated_at_ms) = match cached {
            Some((options, at)) => (options, Some(at)),
            None => (AcpModelOptions::default(), None),
        };
        success(
            id,
            CachedCatalog {
                options,
                known: updated_at_ms.is_some(),
                updated_at_ms,
            },
        )
    }

    pub(super) fn rpc_list_acp_models(
        &self,
        id: &str,
        params: &Value,
        outbound: &Outbound,
    ) -> String {
        let (params, driver) = match self.acp_catalog_request(params) {
            Ok(success) => success,
            Err(err) => return engine_failure(id, err),
        };
        let harness = driver.id();
        let warm = params.warm && params.model.is_none();
        let recent = self
            .inner
            .acp_catalogs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .recent(harness, params.model.as_deref(), Instant::now());
        if let Some(options) = recent {
            if warm && !options.models.is_empty() {
                self.queue_acp_warmup(driver);
            }
            return success(id, options);
        }
        let Some(gate) = self.inner.acp_catalog_gates.get(harness.as_str()).cloned() else {
            return failure(
                id,
                RpcErrorCode::Internal,
                "missing external model probe gate",
            );
        };
        let Ok(permit) = self.inner.acp_catalog_slots.clone().try_acquire_owned() else {
            return engine_failure(
                id,
                EngineError::Harness("external model refresh is busy; try again".into()),
            );
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return failure(id, RpcErrorCode::Internal, "engine runtime is not running");
        };
        let (engine, id, outbound) = (self.clone(), id.to_string(), outbound.clone());
        let mut shutdown = self.inner.shutdown.subscribe();
        runtime.spawn(async move {
            let _permit = permit;
            if outbound.is_closed() || *shutdown.borrow() {
                return;
            }
            let result = engine.refresh_acp_catalog(gate, driver.clone(), params.model, &outbound);
            let result = tokio::select! {
                _ = shutdown.changed() => return,
                result = tokio::time::timeout(Duration::from_secs(25), result) => {
                    result.unwrap_or_else(|_| Err(EngineError::Harness("external model list timed out".into())))
                }
            };
            if outbound.is_closed() {
                return;
            }
            let response = match result {
                Ok(options) => {
                    if warm && !options.models.is_empty() {
                        engine.queue_acp_warmup(driver);
                    }
                    success(&id, options)
                }
                Err(err) => engine_failure(&id, err),
            };
            outbound.push(&response);
        });
        "{}".to_string()
    }

    async fn refresh_acp_catalog(
        &self,
        gate: Arc<tokio::sync::Semaphore>,
        driver: Arc<dyn Harness>,
        model: Option<String>,
        outbound: &Outbound,
    ) -> Result<AcpModelOptions, EngineError> {
        // While one vendor process is warming, let a foreground request
        // finish as soon as its exact row is confirmed, without waiting for
        // the gate (entire model scan) to finish. Prioritize that row next.
        let harness = driver.id();
        let mut updates = self.inner.acp_catalog_updates.subscribe();
        let gate = gate.acquire_owned();
        tokio::pin!(gate);
        let _agent_slot = loop {
            if let Some(options) = self.recent_acp_catalog(harness, model.as_deref()) {
                return Ok(options);
            }
            if outbound.is_closed() {
                return Err(EngineError::Harness(
                    "model picker connection closed".into(),
                ));
            }
            if let Some(id) = &model {
                self.prioritize_acp_warm_model(harness, id);
            }
            tokio::select! {
                slot = &mut gate => break slot.map_err(|_| EngineError::Harness("external model refresh is unavailable".into()))?,
                _ = updates.changed() => {},
            }
        };
        if outbound.is_closed() {
            return Err(EngineError::Harness(
                "model picker connection closed".into(),
            ));
        }
        if let Some(options) = self.recent_acp_catalog(harness, model.as_deref()) {
            return Ok(options);
        }
        let cwd = CatalogScratch::new().map_err(|_| {
            EngineError::Harness(
                "could not prepare a private workspace for external model discovery".into(),
            )
        })?;
        let requested = model.clone().map(ModelId);
        let options = clean_catalog(
            driver
                .acp_model_options(&cwd.0, requested.as_ref())
                .await
                .map_err(|err| EngineError::Harness(err.to_string()))?,
        );
        self.inner
            .acp_catalogs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remember(harness, model, options.clone(), self.now());
        self.notify_acp_catalog_change();
        self.persist_acp_catalogs().await;
        Ok(options)
    }

    fn recent_acp_catalog(
        &self,
        harness: HarnessId,
        model: Option<&str>,
    ) -> Option<AcpModelOptions> {
        self.inner
            .acp_catalogs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .recent(harness, model, Instant::now())
    }

    fn notify_acp_catalog_change(&self) {
        self.inner
            .acp_catalog_updates
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    fn prioritize_acp_warm_model(&self, harness: HarnessId, model: &str) {
        let advertised = self
            .inner
            .acp_catalogs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .permits(harness, model, "");
        if !advertised {
            return;
        }
        let mut priorities = self
            .inner
            .acp_warm_priority
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(queue) = priorities.get_mut(harness.as_str()) else {
            return;
        };
        if queue.iter().any(|queued| queued.0 == model) {
            return;
        }
        if queue.len() >= 32 {
            queue.pop_front();
        }
        queue.push_back(ModelId(model.to_owned()));
    }

    async fn persist_acp_catalogs(&self) {
        let engine = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _writer = engine.inner.acp_catalog_write.lock().unwrap_or_else(|p| p.into_inner());
            let snapshot = engine.inner.acp_catalogs.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if snapshot.persist(&engine.inner.profile, &engine.inner.device_id).is_err() {
                tracing::warn!(target: "keel_engine", "could not persist the external model catalog");
            }
        }).await;
    }

    /// Warm previously discovered, installed providers without waiting for a
    /// picker. Mere presence of an executable does not establish connection.
    pub(super) fn warm_known_acp_catalogs(&self) {
        let drivers: Vec<_> = {
            let known = self
                .inner
                .acp_catalogs
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            self.inner
                .harnesses
                .iter()
                .filter(|driver| {
                    driver.id().is_external()
                        && known.has_known_catalog(driver.id())
                        && driver.installed()
                })
                .cloned()
                .collect()
        };
        for driver in drivers {
            self.queue_acp_warmup(driver);
        }
    }

    fn queue_acp_warmup(&self, driver: Arc<dyn Harness>) {
        let harness = driver.id();
        let Some(gate) = self.inner.acp_catalog_gates.get(harness.as_str()).cloned() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if !self
            .inner
            .acp_warm_scheduled
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(harness.as_str())
        {
            return;
        }
        self.inner
            .acp_warm_priority
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(harness.as_str())
            .or_default();
        let mut recent: Vec<_> = self
            .lock()
            .store
            .registry()
            .view()
            .chats
            .into_iter()
            .filter(|row| {
                row.device_id == self.inner.device_id
                    && row.harness == harness.as_str()
                    && valid_option_id(&row.model)
                    && row.model != ACP_AGENT_DEFAULT
            })
            .map(|row| (row.last_seen_at, row.model))
            .collect();
        recent.sort_by_key(|r| std::cmp::Reverse(r.0));
        let mut seen = HashSet::new();
        let preferred: Vec<_> = recent
            .into_iter()
            .map(|(_, id)| id)
            .filter(|id| seen.insert(id.clone()))
            .take(32)
            .map(ModelId)
            .collect();
        let engine = self.clone();
        let mut shutdown = self.inner.shutdown.subscribe();
        runtime.spawn(async move {
            let changed = std::sync::atomic::AtomicBool::new(false);
            let publish = |model, options: &AcpModelOptions| {
                let accepted = engine
                    .inner
                    .acp_catalogs
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remember_warm_row(harness, model, options.clone(), engine.now());
                if accepted {
                    changed.store(true, std::sync::atomic::Ordering::Relaxed);
                    engine.notify_acp_catalog_change();
                }
            };
            let next_priority = || {
                engine
                    .inner
                    .acp_warm_priority
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get_mut(harness.as_str())
                    .and_then(|queue| queue.pop_back())
            };
            let warm = async {
                let Ok(_slot) = gate.acquire_owned().await else {
                    return;
                };
                if !driver.installed() {
                    return;
                }
                let Ok(cwd) = CatalogScratch::new() else {
                    return;
                };
                let _ = driver
                    .acp_warm_model_options(&cwd.0, &preferred, &publish, &next_priority)
                    .await;
            };
            // At most one bounded warm process per installed provider for this
            // app run, including optional cold-picker warmup. Never retries on
            // account or transport errors. Shutdown drops the stdio child.
            if !*shutdown.borrow() {
                tokio::select! {
                    _ = shutdown.changed() => {},
                    _ = tokio::time::timeout(Duration::from_secs(45), warm) => {},
                }
            }
            engine
                .inner
                .acp_warm_priority
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(harness.as_str());
            if changed.load(std::sync::atomic::Ordering::Relaxed) {
                engine.persist_acp_catalogs().await;
            }
        });
    }

    pub(super) fn begin_acp_run(
        &self,
        state: &mut State,
        chat_id: &str,
        command: &keel_doc::CommandView,
        now: i64,
        participant: Participant<'_>,
    ) -> Result<Start, EngineError> {
        let Participant {
            harness_id,
            model,
            effort,
            bots,
            dm,
            target,
            bots_requested,
            handoff,
        } = participant;
        let tagged = target.map(|bot| bot.id.clone());
        if command.kind != "send"
            || (!handoff && (!command.shown || command.message_id.is_empty()))
            || command.origin_device != self.inner.device_id
            || dm.is_some_and(|bot| bot.builtin && !bot.is_creator())
        {
            return Err(unsupported_acp_options());
        }
        let doc = state
            .store
            .session(chat_id)
            .ok_or(EngineError::UnknownChat)?;
        let view = doc.view();
        // Each participant owns both its vendor process and host-private binding.
        let key = match target {
            Some(bot) => format!("{chat_id}:bot:{}:{}", bot.id, harness_id.as_str()),
            None if dm.is_some() => dm_key(state, chat_id, harness_id)?,
            None => chat_id.to_string(),
        };
        let permission_modes = self
            .inner
            .harnesses
            .iter()
            .find(|h| h.id() == harness_id && h.installed())
            .ok_or_else(|| EngineError::Harness("external agent is not installed".into()))?
            .permission_modes();
        let registry = state.store.registry().view();
        let row = registry
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .ok_or(EngineError::UnknownChat)?;
        if row.plan_mode {
            return Err(EngineError::BadParams(
                "Turn off Plan mode to use an external agent".into(),
            ));
        }
        let permission =
            supported_permission(PermissionMode::parse(&row.permission), permission_modes);
        let attachments = attachments::resolve(&self.inner.profile, &command.attachments)
            .map_err(EngineError::BadParams)?;
        if !valid_options(model, effort)
            || view.meta.host_device != self.inner.device_id
            || !view.meta.sidechat_context.is_empty()
        {
            return Err(unsupported_acp_options());
        }
        let cwd = Path::new(&view.meta.cwd)
            .canonicalize()
            .ok()
            .filter(|path| path.is_dir())
            .ok_or_else(|| EngineError::Harness("external chat workspace is unavailable".into()))?;
        let cwd_key = cwd
            .to_str()
            .ok_or_else(|| {
                EngineError::Harness("external chat workspace must be a UTF-8 path".into())
            })?
            .to_string();
        let resume = match state.store.acp_binding(&key)? {
            Some(binding) if binding.harness == harness_id.as_str() && binding.cwd == cwd_key => {
                Some(NativeSessionId(binding.session_id))
            }
            Some(_) => {
                return Err(EngineError::Harness(
                    "external session does not match this chat's agent and workspace".into(),
                ));
            }
            None => None,
        };
        let mut context = Vec::new();
        if let Some(bot) = dm.or(target) {
            context.push(bot.effective_system_prompt());
            context.push("Check applicable project rules before editing. Keep private notes and intermediate previews out of shared work. Verify final outputs before delivery. Report blocked checks and failed deliveries. Confirm scope and consequences before irreversible actions.".to_owned());
        }
        if target.is_some() {
            context.push(
                "Reply as yourself in this shared chat. To pass, reply only with <no_reply/>."
                    .into(),
            );
        }
        if dm.is_none()
            && bots_requested
            && let Some(roster) = available_bots_block(bots, tagged.as_deref())
        {
            context.push(roster);
        }
        let append = !handoff && !view.messages.iter().any(|m| m.id == command.message_id);
        let seen = if dm.is_none() {
            let participant = tagged
                .as_ref()
                .map_or_else(|| "main".into(), |id| format!("bot:{id}"));
            let history = chat_context_block(
                &view,
                &participant,
                &command.message_id,
                bots,
                resume.is_some(),
            );
            if !history.is_empty() {
                context.push(format!(
                    "Earlier shared messages (context only):\n{history}"
                ));
            }
            Some((
                participant,
                (view.messages.len() + usize::from(append)) as i64,
            ))
        } else {
            None
        };
        if append {
            doc.append_message(&command.message_id, "user", now)?;
            doc.append_text(&command.message_id, "body", &command.text)?;
            doc.set_attachments(&command.message_id, &command.attachments)?;
            for mut frame in command.design_refs.clone() {
                if frame.valid() && frame.belongs_to_chat(chat_id) {
                    frame.board_chat_id = Some(chat_id.to_owned());
                    let part_id = format!("design-frame-{}", frame.target_node_id());
                    let spec = serde_json::json!({"component": "design_frame", "frame": frame}).to_string();
                    let _ = doc.put_ui(&command.message_id, &part_id, &spec);
                }
            }
        }
        let run_id = Uuid::new_v4().to_string();
        let journal = Journal::create_attributed(
            &journal_path(&self.inner.profile, chat_id, &run_id),
            &command.command_id.to_string(),
            now,
            tagged.as_deref(),
        )?;
        self.mark(state, chat_id, command.command_id, Outcome::Processed, now);
        save(state, now, false, self.inner.compaction_bytes)?;
        let (control, inbound) = mpsc::unbounded_channel();
        state.push_live_run(
            chat_id,
            Live {
                run_id: run_id.clone(),
                harness_id,
                command_id: command.command_id,
                control,
                permission,
                permission_modes,
                journal,
                task: None,
                last_event_ms: now,
                seen_ms: now,
                last_seq: 1,
                model_retry: None,
                interrupt_sent: false,
                interrupt_at: None,
                watchdog: false,
                direct_teammate: dm.is_some(),
                bot_id: tagged.clone(),
                handoff_messages: Vec::new(),
                pending_bot_reply: tagged.as_ref().map(|_| PendingBotReply::default()),
                assistant_id: None,
                segments: Segments::default(),
                open_children: Default::default(),
                turn_messages: Vec::new(),
                file_edits: genui::TurnEdits::new(cwd.clone()),
                pending_frame_refs: frame_agent::PendingFrameRefs::default(),
                tool_outcome_summary: None,
                bots_requested: dm.is_none() && bots_requested,
                carry: Vec::new(),
                asked: Vec::new(),
                asked_id: None,
            },
        );
        if dm.is_none()
            && !handoff
            && state.store.registry().view().chats.iter().any(|row| {
                row.id == chat_id && matches!(row.title.as_str(), DEFAULT_CHAT_TITLE | "Chat")
            })
            && let Some(title) = topic_title(&command.text)
        {
            let _ = state.store.registry().rename_chat(chat_id, &title);
        }
        self.set_status(state, chat_id, ChatStatus::Running);
        if !handoff {
            if append || dm.is_none() {
                self.push_message(state, chat_id, &command.message_id);
            }
            self.touch_preview(state, chat_id, now, &command.text);
        }

        let data_dir = compute_data_dir(&self.inner.profile);
        let socket = browser::BrowserHost::path(&data_dir);
        self.inner.browser.set_root(chat_id, cwd.clone());
        self.inner.browser.set_design(
            chat_id,
            design::Library::new(&self.inner.profile, &cwd, &command.attachments),
        );
        if target.is_none() && dm.is_none() {
            let handle = self
                .inner
                .browser
                .start_frame_run(&socket, chat_id, &run_id);
            keel_harness::set_design_frames_token(chat_id, handle.as_deref().unwrap_or_default());
        }

        let engine = self.clone();
        let bound_chat = chat_id.to_string();
        let bound_run = run_id.clone();
        let binding_key = key.clone();
        let report_acp_session: AcpSessionReport = Arc::new(move |session| {
            engine.bind_acp_session(
                &bound_chat,
                &bound_run,
                &binding_key,
                harness_id,
                &cwd_key,
                session,
            )
        });
        let engine = self.clone();
        let bound_chat = chat_id.to_string();
        let bound_run = run_id.clone();
        let report_acp_card =
            Arc::new(move |spec: &Value| engine.store_acp_card(&bound_chat, &bound_run, spec));
        Ok(Start {
            chat_id: chat_id.to_string(),
            run_id,
            harness_id,
            spec: SessionSpec {
                cwd,
                model: ModelId(model_or_default(model).to_string()),
                reasoning: (!effort.is_empty()).then(|| ReasoningLevel(effort.into())),
                resume,
                initial_text: command.text.clone(),
                chat_context: (!context.is_empty()).then(|| context.join("\n\n")),
                sidechat_context: None,
                available_bots: None,
                team_bots: Vec::new(),
                team_dispatch: None,
                attachments,
                report_session: None,
                report_acp_session: Some(report_acp_session),
                report_acp_card: Some(report_acp_card),
                report_usage: None,
                data_dir: Some(data_dir),
                browser_sock: Some(socket),
                browser_chat: Some(chat_id.to_owned()),
                chat_id: Some(key),
                permission,
                plan_mode: false,
                project: None,
                longer_cache: false,
                keep_cache_warm: false,
                idle_eviction_timeout_secs: Some(15 * 60),
                scratch: false,
                allow_external_paths: false,
                bot: None,
                direct_teammate: dm.is_some(),
                bot_creator: dm.is_some_and(|bot| bot.is_creator()),
            },
            inbound,
            seen,
        })
    }

    fn bind_acp_session(
        &self,
        chat_id: &str,
        run_id: &str,
        binding_key: &str,
        harness_id: HarnessId,
        cwd: &str,
        session: AcpSession,
    ) -> Result<(), HarnessError> {
        let state = self.lock();
        let active = state
            .live_run(chat_id, run_id)
            .is_some_and(|run| run.harness_id == harness_id && !run.interrupt_sent);
        if !active {
            return Err(HarnessError::Failed(
                "external session start was cancelled".into(),
            ));
        }
        if session.session_id.trim().is_empty()
            || session.session_id.len() > 1024
            || session.session_id.chars().any(char::is_control)
            || session.protocol_version == 0
        {
            return Err(HarnessError::Failed(
                "external agent returned an invalid session binding".into(),
            ));
        }
        state
            .store
            .bind_acp_session(&AcpBinding {
                chat_id: binding_key.to_string(),
                harness: harness_id.as_str().to_string(),
                cwd: cwd.to_string(),
                session_id: session.session_id,
                protocol_version: session.protocol_version,
            })
            .map_err(|err| HarnessError::Failed(format!("could not save external session: {err}")))
    }

    /// One answer to one currently presented ACP request. The adapter checks
    /// the connection/session/request mapping independently before replying.
    pub(super) fn answer_acp_question(
        &self,
        state: &mut State,
        chat_id: &str,
        command: &keel_doc::CommandView,
        now: i64,
    ) -> QueueStatus {
        let mut answers = parse_answers(&command.answers);
        let target = match answers.as_slice() {
            [answer] => state.live.get(chat_id).and_then(|runs| {
                runs.iter().find_map(|run| {
                    if !run.harness_id.is_external()
                        || run.interrupt_sent
                        || run.control.is_closed()
                        || run.asked_id.as_deref() != Some(command.question_id.as_str())
                    {
                        return None;
                    }
                    let question = run.asked.iter().find(|q| {
                        q.id == answer.question_id
                            && q.kind == answer.kind
                            && q.options.iter().any(|opt| {
                                opt.id == answer.value
                                    && matches!(
                                        opt.role,
                                        OptionRole::AllowOnce | OptionRole::RejectOnce
                                    )
                            })
                    })?;
                    Some((run.run_id.clone(), question.clone()))
                })
            }),
            _ => None,
        };
        let Some((run_id, question)) = target else {
            self.mark(state, chat_id, command.command_id, Outcome::Rejected, now);
            return QueueStatus::Rejected;
        };
        let receipt = keel_proto::Receipt::for_answer(&question, &answers[0]);
        self.mark(state, chat_id, command.command_id, Outcome::Processed, now);
        if save(state, now, false, self.inner.compaction_bytes).is_err() {
            return QueueStatus::Rejected;
        }
        if let Some(run) = state.live_run_mut(chat_id, &run_id) {
            if run.bot_id.is_some()
                && let Some(local) = answers[0].question_id.strip_prefix(&format!("{run_id}:"))
            {
                answers[0].question_id = local.to_owned();
            }
            if run.control.send(ControlMsg::Answer { answers }).is_err() {
                return QueueStatus::Rejected;
            }
            run.asked.clear();
            run.asked_id = None;
            self.write_receipts(state, chat_id, &run_id, vec![(question.id, receipt)], now);
            self.refresh_questions(state, chat_id);
        }
        QueueStatus::Processed
    }
}

/// External tool reports are display data, not control-plane receipts.
pub(super) fn filter_event(event: &mut AgentEvent, interrupted: bool) -> bool {
    if event.subagent().is_some() {
        return false;
    }
    match event {
        AgentEvent::ToolFinished {
            images,
            output_tail,
            diff,
            ..
        } => {
            images.clear();
            output_tail.clear();
            *diff = None;
        }
        AgentEvent::Question { questions, .. } => {
            if interrupted || questions.len() != 1 {
                return false;
            }
            let question = &mut questions[0];
            question.multi = false;
            question.other = false;
            question.options.retain(|option| {
                matches!(option.role, OptionRole::AllowOnce | OptionRole::RejectOnce)
            });
            if question.options.is_empty() {
                return false;
            }
        }
        AgentEvent::Done { status }
            if interrupted && matches!(status, TurnStatus::Completed {}) =>
        {
            *status = TurnStatus::Interrupted {};
        }
        AgentEvent::Usage { .. }
        | AgentEvent::ModelRetry { .. }
        | AgentEvent::ToolOutcomeSummary { .. }
        | AgentEvent::SubagentStarted { .. }
        | AgentEvent::SubagentRejected { .. }
        | AgentEvent::SubagentDone { .. }
        | AgentEvent::SubagentMeta { .. } => return false,
        _ => {}
    }
    true
}
