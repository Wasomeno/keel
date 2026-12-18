//! Host-private picker evidence, never authority to send through an agent.
use std::io::{Read, Write};

use super::{clean_catalog, valid_option_id};
use keel_harness::{ACP_AGENT_DEFAULT, AcpModelOptions};
use keel_proto::HarnessId;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, Instant};
use uuid::Uuid;

// Three built-in agents, each allowed one 128-model warm scan. Keep their
// dependent effort evidence compact instead of storing the full model list
// redundantly for every model.
const CATALOG_LIMIT: usize = 400;
const CATALOG_FRESH: Duration = Duration::from_secs(30);
const FILE: &str = "acp-model-catalog-v1.json";
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Default)]
pub(crate) struct Catalogs(Vec<CatalogEntry>);

#[derive(Clone, Serialize, Deserialize)]
struct CatalogEntry {
    harness: HarnessId,
    requested_model: Option<String>,
    #[serde(skip)]
    fetched: Option<Instant>,
    updated_at_ms: i64,
    options: AcpModelOptions,
}

#[derive(Serialize, Deserialize)]
struct LocalFile {
    version: u8,
    device_id: String,
    entries: Vec<CatalogEntry>,
}

impl Catalogs {
    pub(super) fn cached(
        &self,
        harness: HarnessId,
        model: Option<&str>,
    ) -> Option<(AcpModelOptions, i64)> {
        self.selection_entry(harness, model)
            .map(|entry| (self.options_for(entry), entry.updated_at_ms))
    }

    pub(super) fn recent(
        &self,
        harness: HarnessId,
        model: Option<&str>,
        now: Instant,
    ) -> Option<AcpModelOptions> {
        self.selection_entry(harness, model)
            .filter(|entry| {
                entry
                    .fetched
                    .is_some_and(|then| now.saturating_duration_since(then) < CATALOG_FRESH)
            })
            .map(|entry| self.options_for(entry))
    }

    pub(super) fn has_known_catalog(&self, harness: HarnessId) -> bool {
        self.entry(harness, None)
            .is_some_and(|entry| !entry.options.models.is_empty())
    }

    fn selection_entry(&self, harness: HarnessId, model: Option<&str>) -> Option<&CatalogEntry> {
        self.entry(harness, model).or_else(|| {
            let model = model?;
            self.entry(harness, None)
                .filter(|base| base.options.current_model.as_deref() == Some(model))
        })
    }

    fn options_for(&self, entry: &CatalogEntry) -> AcpModelOptions {
        let mut options = entry.options.clone();
        if entry.requested_model.is_some()
            && let Some(base) = self.entry(entry.harness, None)
        {
            options.models.clone_from(&base.options.models);
        }
        options
    }

    fn entry(&self, harness: HarnessId, model: Option<&str>) -> Option<&CatalogEntry> {
        self.0
            .iter()
            .rev()
            .find(|entry| entry.harness == harness && entry.requested_model.as_deref() == model)
    }

    pub(super) fn remember(
        &mut self,
        harness: HarnessId,
        model: Option<String>,
        mut options: AcpModelOptions,
        updated_at_ms: i64,
    ) {
        let listed = |id: &str| options.models.iter().any(|row| row.id == id);
        self.0.retain(|entry| {
            entry.harness != harness
                || (entry.requested_model != model
                    && entry.requested_model.as_deref().is_none_or(listed))
        });
        // Successful snapshots report the actual offered model universe. An
        // older dependent cache entry cannot revive an account's removed ID.
        for entry in self.0.iter_mut().filter(|entry| entry.harness == harness) {
            if let Some(id) = entry.requested_model.as_deref() {
                entry.options.models = options
                    .models
                    .iter()
                    .filter(|row| row.id == id)
                    .cloned()
                    .collect();
            } else {
                entry.options.models.clone_from(&options.models);
            }
            if entry
                .options
                .current_model
                .as_deref()
                .is_some_and(|id| !listed(id))
            {
                entry.options.current_model = None;
                entry.options.current_reasoning = None;
                entry.options.reasoning.clear();
            } else if entry.options.current_model.is_some()
                && entry.options.current_model == options.current_model
            {
                entry.options.reasoning.clone_from(&options.reasoning);
                entry
                    .options
                    .current_reasoning
                    .clone_from(&options.current_reasoning);
            }
        }
        if let Some(id) = model.as_deref() {
            options.models.retain(|row| row.id == id);
        }
        self.push(CatalogEntry {
            harness,
            requested_model: model,
            fetched: Some(Instant::now()),
            updated_at_ms,
            options,
        });
    }

    pub(super) fn remember_warm_row(
        &mut self,
        harness: HarnessId,
        model: Option<String>,
        options: AcpModelOptions,
        updated_at_ms: i64,
    ) -> bool {
        let mut options = clean_catalog(options);
        let Some(id) = model else {
            self.remember(harness, None, options, updated_at_ms);
            return true;
        };
        if !valid_option_id(&id)
            || options.current_model.as_deref() != Some(id.as_str())
            || options.reasoning.len() > 128
        {
            return false;
        }
        let Some(model) = self
            .entry(harness, None)
            .and_then(|base| base.options.models.iter().find(|row| row.id == id))
        else {
            return false;
        };
        options.models = vec![model.clone()];
        self.0.retain(|entry| {
            entry.harness != harness || entry.requested_model.as_ref() != Some(&id)
        });
        self.push(CatalogEntry {
            harness,
            requested_model: Some(id),
            fetched: Some(Instant::now()),
            updated_at_ms,
            options,
        });
        true
    }

    fn push(&mut self, entry: CatalogEntry) {
        if self.0.len() >= CATALOG_LIMIT {
            // A dependent effort lookup must not evict a provider's last
            // complete list used in global search.
            let oldest = self
                .0
                .iter()
                .position(|entry| entry.requested_model.is_some())
                .unwrap_or(0);
            self.0.remove(oldest);
        }
        self.0.push(entry);
    }

    pub(super) fn permits(&self, harness: HarnessId, model: &str, reasoning: &str) -> bool {
        // A draft can use previously advertised evidence. The actual ACP
        // session independently validates and applies exact choices at send.
        self.0.iter().rev().any(|entry| {
            entry.harness == harness
                && entry.options.models.iter().any(|choice| choice.id == model)
                && (reasoning.is_empty()
                    || (entry.options.current_model.as_deref() == Some(model)
                        && entry
                            .options
                            .reasoning
                            .iter()
                            .any(|choice| choice.id == reasoning)))
        })
    }

    pub(crate) fn load(profile: &Path, device_id: &str) -> Self {
        Self::load_local(profile, device_id).unwrap_or_default()
    }

    fn load_local(profile: &Path, device_id: &str) -> Option<Self> {
        let mut open = std::fs::OpenOptions::new();
        open.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = open.open(profile.join(FILE)).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
            return None;
        }
        let mut raw = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut raw).ok()?;
        if raw.len() > MAX_BYTES {
            return None;
        }
        let decoded: LocalFile = serde_json::from_slice(&raw).ok()?;
        if decoded.version != 1
            || decoded.device_id != device_id
            || decoded.entries.len() > CATALOG_LIMIT
        {
            return None;
        }
        let mut entries = Vec::new();
        for mut entry in decoded.entries {
            if !entry.harness.is_external()
                || entry.updated_at_ms < 0
                || entry
                    .requested_model
                    .as_deref()
                    .is_some_and(|id| !valid_option_id(id) || id == ACP_AGENT_DEFAULT)
            {
                continue;
            }
            entry.options = clean_catalog(entry.options);
            if entry
                .requested_model
                .as_deref()
                .is_some_and(|id| entry.options.current_model.as_deref() != Some(id))
            {
                continue;
            }
            if let Some(id) = entry.requested_model.as_deref() {
                entry.options.models.retain(|row| row.id == id);
            }
            entries.push(entry);
        }
        Some(Self(entries))
    }

    /// Keep a previous complete snapshot until a complete replacement is on
    /// disk. Called on a background worker, never holding the picker read lock.
    pub(super) fn persist(&self, profile: &Path, device_id: &str) -> std::io::Result<()> {
        let mut wire = LocalFile {
            version: 1,
            device_id: device_id.to_string(),
            entries: self.0.clone(),
        };
        let contents = loop {
            let bytes = serde_json::to_vec(&wire)?;
            if bytes.len() <= MAX_BYTES {
                break bytes;
            }
            let Some(i) = wire
                .entries
                .iter()
                .position(|entry| entry.requested_model.is_some())
            else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "external model catalog exceeds its cache limit",
                ));
            };
            wire.entries.remove(i);
        };
        let destination = profile.join(FILE);
        let temp = profile.join(format!(".{FILE}.{}", Uuid::new_v4()));
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        let mut file = open.open(&temp)?;
        let result = file
            .write_all(&contents)
            .and_then(|_| file.sync_all())
            .and_then(|_| std::fs::rename(&temp, &destination));
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keel_harness::AcpOption;

    fn options(model: &str) -> AcpModelOptions {
        let option = |id: &str| AcpOption {
            id: id.to_owned(),
            name: id.to_owned(),
            ..AcpOption::default()
        };
        AcpModelOptions {
            models: vec![option(model)],
            reasoning: vec![option("high")],
            current_model: Some(model.into()),
            current_reasoning: Some("high".into()),
        }
    }

    #[test]
    fn acp_draft_choice_survives_picker_freshness_expiration() {
        let harness = HarnessId::AcpClaude;
        let mut catalogs = Catalogs::default();
        catalogs.remember(
            harness,
            Some("paper/pro".into()),
            options("paper/pro"),
            1234,
        );
        let now = catalogs.0[0].fetched.unwrap();
        assert!(catalogs.recent(harness, Some("paper/pro"), now).is_some());
        assert!(
            catalogs
                .recent(harness, Some("paper/pro"), now + Duration::from_secs(360))
                .is_none()
        );
        assert!(catalogs.permits(harness, "paper/pro", "high"));
        assert!(!catalogs.permits(harness, "paper/pro", "unadvertised"));
        assert!(!catalogs.permits(HarnessId::AcpFactory, "paper/pro", "high"));
    }

    #[test]
    fn acp_catalog_reopens_only_for_its_host_and_drops_removed_options() {
        let dir = super::super::CatalogScratch::new().unwrap();
        let harness = HarnessId::AcpClaude;
        let mut catalogs = Catalogs::default();
        catalogs.remember(harness, None, options("paper/pro"), 11);
        catalogs.remember(harness, Some("paper/pro".into()), options("paper/pro"), 12);
        catalogs.persist(&dir.0, "host-a").unwrap();
        let mut reopened = Catalogs::load(&dir.0, "host-a");
        assert_eq!(reopened.cached(harness, None).unwrap().1, 11);
        assert!(reopened.permits(harness, "paper/pro", "high"));
        assert!(reopened.recent(harness, None, Instant::now()).is_none());
        assert!(
            Catalogs::load(&dir.0, "host-b")
                .cached(harness, None)
                .is_none()
        );
        reopened.remember(harness, None, options("paper/base"), 13);
        reopened.persist(&dir.0, "host-a").unwrap();
        let last = Catalogs::load(&dir.0, "host-a");
        assert!(!last.permits(harness, "paper/pro", "high"));
        assert!(last.cached(harness, Some("paper/pro")).is_none());
        assert_eq!(
            last.cached(harness, None).unwrap(),
            (options("paper/base"), 13)
        );
    }
}
