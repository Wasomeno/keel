//! Curated MCP server catalog: `mcp.json` next to the skills index, refreshed
//! stale-while-revalidate with ETag caching, a disk cache, and a bundled
//! snapshot so Discover works offline and on first launch. Entries that don't
//! validate are dropped one by one, so a bad entry never empties the catalog.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keel_proto::mcp::{MCP_SERVER_NAME_MAX, valid_user_mcp_server_id};
use serde::{Deserialize, Serialize};

use crate::skill_catalog;

/// Default remote URL for the curated `mcp.json` index (same bucket as
/// `skills.json`). Override with `KEEL_MCP_INDEX_URL`.
pub const DEFAULT_INDEX_URL: &str = "https://keel-skills.arndev.nl/mcp.json";

/// Bundled fallback snapshot.
pub const BUNDLED_INDEX_JSON: &str = include_str!("../../../assets/mcp.json");

const CACHE_TTL_SECS: u64 = 6 * 60 * 60;
const INDEX_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_INDEX_BYTES: usize = 1024 * 1024;
/// More than this many secrets is a setup the catalog form isn't for.
pub const MAX_SECRETS: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpIndex {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub updated_at: String,
    /// Raw entries; [`McpIndex::valid`] keeps the ones that validate.
    #[serde(default)]
    pub servers: Vec<serde_json::Value>,
}

fn default_version() -> u32 {
    1
}

/// One value the user must supply: an env var (stdio) or a header (http).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpSecret {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// Shown masked and never echoed. Defaults to true.
    #[serde(default = "default_true")]
    pub secret: bool,
    /// Prepended to the typed value, e.g. `Bearer `.
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub help_url: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpCatalogTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env_required: Vec<McpSecret>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers_required: Vec<McpSecret>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpCatalogEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    pub description: String,
    #[serde(default)]
    pub category: String,
    /// GitHub `owner/repo`: the source, and the icon's owner.
    #[serde(default)]
    pub repo: String,
    /// GitHub owner whose avatar is the icon, when `repo` isn't the source.
    #[serde(default)]
    pub icon_owner: String,
    /// Bundled logo slug (`mcp-logos/{icon}.png`), when the GitHub avatar
    /// is a wordmark, a photo, or the wrong product.
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub featured: bool,
    pub transport: McpCatalogTransport,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl McpCatalogEntry {
    /// Bundled logo slug, when set and well formed.
    pub fn icon_asset(&self) -> Option<&str> {
        let name = self.icon.trim();
        valid_icon(name).then_some(name)
    }

    /// The GitHub owner whose avatar stands for this server.
    pub fn icon_owner(&self) -> Option<&str> {
        let owner = if self.icon_owner.trim().is_empty() {
            self.repo.split_once('/').map(|(o, _)| o)?
        } else {
            self.icon_owner.trim()
        };
        valid_owner(owner).then_some(owner)
    }

    pub fn source_url(&self) -> String {
        if !self.homepage.trim().is_empty() {
            self.homepage.trim().to_string()
        } else if !self.repo.trim().is_empty() {
            format!("https://github.com/{}", self.repo.trim())
        } else {
            String::new()
        }
    }

    fn secrets(&self) -> &[McpSecret] {
        match &self.transport {
            McpCatalogTransport::Stdio { env_required, .. } => env_required,
            McpCatalogTransport::Http {
                headers_required, ..
            } => headers_required,
        }
    }

    /// Why this entry can't be offered, if it can't.
    pub fn problem(&self) -> Option<String> {
        if !valid_user_mcp_server_id(&self.id) {
            return Some(format!("bad id {:?}", self.id));
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > MCP_SERVER_NAME_MAX {
            return Some(format!("{}: bad name", self.id));
        }
        if self.description.trim().is_empty() {
            return Some(format!("{}: no description", self.id));
        }
        match &self.transport {
            McpCatalogTransport::Stdio { command, .. } => {
                if command.trim().is_empty() || command.contains(char::is_whitespace) {
                    return Some(format!("{}: bad command", self.id));
                }
            }
            McpCatalogTransport::Http { url, .. } => {
                if !url.starts_with("https://") || url.contains(char::is_whitespace) {
                    return Some(format!("{}: URL must be https", self.id));
                }
            }
        }
        let secrets = self.secrets();
        if secrets.len() > MAX_SECRETS {
            return Some(format!("{}: too many secrets", self.id));
        }
        let header = matches!(self.transport, McpCatalogTransport::Http { .. });
        for s in secrets {
            let ok = !s.name.is_empty()
                && s.name.chars().all(|c| {
                    if header {
                        c.is_ascii_alphanumeric() || c == '-'
                    } else {
                        c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'
                    }
                });
            if !ok {
                return Some(format!("{}: bad secret name {:?}", self.id, s.name));
            }
        }
        None
    }
}

fn valid_icon(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && !owner.contains("..")
        && owner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl McpIndex {
    /// Entries that parse and validate, first of each id only.
    pub fn valid(&self) -> Vec<McpCatalogEntry> {
        let mut out: Vec<McpCatalogEntry> = Vec::new();
        for raw in &self.servers {
            let Ok(entry) = serde_json::from_value::<McpCatalogEntry>(raw.clone()) else {
                continue;
            };
            if entry.problem().is_some() || out.iter().any(|e| e.id == entry.id) {
                continue;
            }
            out.push(entry);
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpCatalogView {
    #[serde(flatten)]
    pub entry: McpCatalogEntry,
    pub source_url: String,
    pub avatar_path: Option<String>,
    /// `owner/_`, for `prefetch_skill_avatars`.
    pub avatar_repo: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpBrowseResponse {
    pub servers: Vec<McpCatalogView>,
    pub updated_at: String,
    pub fetched_at: u64,
    /// `"remote"`, `"cache"`, or `"bundled"`.
    pub source: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskCache {
    fetched_at: u64,
    etag: Option<String>,
    index: McpIndex,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mcp-catalog-cache.json")
}

fn index_url() -> String {
    std::env::var("KEEL_MCP_INDEX_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_INDEX_URL.to_string())
}

pub fn bundled_index() -> Result<McpIndex, String> {
    serde_json::from_str::<McpIndex>(BUNDLED_INDEX_JSON)
        .map_err(|err| format!("Bundled MCP catalog is invalid: {err}"))
}

fn read_disk_cache(data_dir: &Path) -> Option<DiskCache> {
    let text = fs::read_to_string(cache_path(data_dir)).ok()?;
    serde_json::from_str::<DiskCache>(&text).ok()
}

fn write_disk_cache(data_dir: &Path, cache: &DiskCache) -> Result<(), String> {
    let path = cache_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(cache).map_err(|err| err.to_string())?;
    fs::write(&tmp, body).map_err(|err| err.to_string())?;
    fs::rename(&tmp, &path).map_err(|err| err.to_string())
}

enum FetchOutcome {
    Updated {
        index: McpIndex,
        etag: Option<String>,
    },
    NotModified,
}

fn fetch_remote_index(url: &str, etag: Option<&str>) -> Result<FetchOutcome, String> {
    let mut req = ureq::get(url)
        .set("User-Agent", "Keel")
        .set("Accept", "application/json")
        .timeout(INDEX_TIMEOUT);
    if let Some(tag) = etag {
        req = req.set("If-None-Match", tag);
    }
    match req.call() {
        Ok(resp) => {
            if resp.status() == 304 {
                return Ok(FetchOutcome::NotModified);
            }
            let new_etag = resp.header("ETag").map(str::to_string);
            let mut buf = Vec::new();
            resp.into_reader()
                .take((MAX_INDEX_BYTES + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|err| format!("Couldn't read the MCP catalog: {err}"))?;
            if buf.len() > MAX_INDEX_BYTES {
                return Err("The MCP catalog is too large.".into());
            }
            let index: McpIndex = serde_json::from_slice(&buf)
                .map_err(|err| format!("The MCP catalog isn't valid JSON: {err}"))?;
            Ok(FetchOutcome::Updated {
                index,
                etag: new_etag,
            })
        }
        Err(ureq::Error::Status(304, _)) => Ok(FetchOutcome::NotModified),
        Err(ureq::Error::Status(code, _)) => Err(format!("Catalog server returned HTTP {code}.")),
        Err(ureq::Error::Transport(err)) => Err(format!("Couldn't reach the catalog: {err}")),
    }
}

/// Pick the index to show. `fetch` is only called when the cache is missing
/// or stale (or `force`), never when `cache_only`.
fn choose_index(
    data_dir: &Path,
    force: bool,
    cache_only: bool,
    now: u64,
    fetch: impl FnOnce(Option<&str>) -> Result<FetchOutcome, String>,
) -> Result<(McpIndex, u64, String, Option<String>), String> {
    let cached = read_disk_cache(data_dir);
    let mut warning = None;
    let fallback = |cached: Option<DiskCache>| -> Result<(McpIndex, u64, String), String> {
        Ok(match cached {
            Some(c) => (c.index, c.fetched_at, "cache".to_string()),
            None => (bundled_index()?, 0, "bundled".to_string()),
        })
    };
    let stale = cached
        .as_ref()
        .is_none_or(|c| now.saturating_sub(c.fetched_at) >= CACHE_TTL_SECS);
    let (index, fetched_at, source) = if cache_only || !(force || stale) {
        fallback(cached)?
    } else {
        let etag = if force {
            None
        } else {
            cached.as_ref().and_then(|c| c.etag.clone())
        };
        match fetch(etag.as_deref()) {
            Ok(FetchOutcome::Updated { index, etag }) if !index.valid().is_empty() => {
                let next = DiskCache {
                    fetched_at: now,
                    etag,
                    index: index.clone(),
                };
                let _ = write_disk_cache(data_dir, &next);
                (index, now, "remote".to_string())
            }
            Ok(FetchOutcome::Updated { .. }) => {
                warning = Some("The remote MCP catalog has no usable servers.".to_string());
                fallback(cached)?
            }
            Ok(FetchOutcome::NotModified) => match cached {
                Some(mut c) => {
                    c.fetched_at = now;
                    let _ = write_disk_cache(data_dir, &c);
                    (c.index, now, "cache".to_string())
                }
                None => (bundled_index()?, 0, "bundled".to_string()),
            },
            Err(err) => {
                warning = Some(err);
                fallback(cached)?
            }
        }
    };
    // A newer bundled snapshot (a fresh app build) wins over an older index.
    Ok(match bundled_index() {
        Ok(bundled) if bundled.updated_at > index.updated_at => {
            (bundled, 0, "bundled".to_string(), warning)
        }
        _ => (index, fetched_at, source, warning),
    })
}

/// Browse the curated MCP catalog (see the skills catalog for the same
/// stale-while-revalidate contract).
pub fn browse_mcp(
    data_dir: &Path,
    force: bool,
    cache_only: bool,
) -> Result<McpBrowseResponse, String> {
    let (index, fetched_at, source, warning) =
        choose_index(data_dir, force, cache_only, now_unix(), |etag| {
            fetch_remote_index(&index_url(), etag)
        })?;
    let servers = index
        .valid()
        .into_iter()
        .map(|entry| {
            // A bundled mark wins: don't prefetch a GitHub avatar that
            // would fight it (wordmark, photo, or the wrong product).
            let owner = if entry.icon_asset().is_some() {
                None
            } else {
                entry.icon_owner().map(str::to_string)
            };
            let avatar_path = owner
                .as_deref()
                .map(|o| skill_catalog::avatar_file_path(data_dir, o))
                .filter(|p| p.is_file())
                .map(|p| p.to_string_lossy().into_owned());
            McpCatalogView {
                source_url: entry.source_url(),
                avatar_repo: owner.map(|o| format!("{o}/_")),
                avatar_path,
                entry,
            }
        })
        .collect();
    Ok(McpBrowseResponse {
        servers,
        updated_at: index.updated_at,
        fetched_at,
        source,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("keel-mcp-cat-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn index(updated_at: &str, servers: serde_json::Value) -> McpIndex {
        serde_json::from_value(serde_json::json!({
            "version": 1, "updated_at": updated_at, "servers": servers
        }))
        .unwrap()
    }

    fn deepwiki() -> serde_json::Value {
        serde_json::json!({
            "id": "deepwiki", "name": "DeepWiki", "description": "Docs",
            "transport": { "type": "http", "url": "https://mcp.deepwiki.com/mcp" }
        })
    }

    #[test]
    fn catalog_names_match_install_limits_and_reserved_namespaces() {
        let mut entry: McpCatalogEntry = serde_json::from_value(deepwiki()).unwrap();
        entry.name = format!(" {} ", "界".repeat(MCP_SERVER_NAME_MAX));
        assert!(entry.problem().is_none());
        entry.name.push('界');
        assert!(entry.problem().is_some());
        entry.name = "Valid".into();
        for id in ["keel-ui", "keel-browser", "keel-design-bank", "keel-design-frames", "bad--id", "bad-"] {
            entry.id = id.into();
            assert!(entry.problem().is_some(), "{id}");
        }
        entry.id = "a".repeat(keel_proto::mcp::MCP_SERVER_ID_MAX);
        assert!(entry.problem().is_none());
        entry.id.push('a');
        assert!(entry.problem().is_some());
    }

    #[test]
    fn bundled_catalog_is_whole_and_every_entry_validates() {
        let index = bundled_index().expect("bundled mcp.json parses");
        let valid = index.valid();
        assert_eq!(
            valid.len(),
            index.servers.len(),
            "every bundled entry validates"
        );
        assert!(valid.len() >= 20);
        assert!(valid.iter().any(|e| e.featured));
        for e in &valid {
            assert!(!e.author.is_empty(), "{} has an author", e.id);
            assert!(!e.category.is_empty(), "{} has a category", e.id);
            assert!(
                e.source_url().starts_with("https://"),
                "{} links its source",
                e.id
            );
            assert!(e.icon_owner().is_some(), "{} has an icon owner", e.id);
            for s in e.secrets() {
                assert!(s.secret, "{}: {} is masked", e.id, s.name);
                assert!(
                    !s.description.is_empty(),
                    "{}: {} says what it is",
                    e.id,
                    s.name
                );
            }
        }
    }

    #[test]
    fn bad_entries_drop_alone_and_duplicates_keep_the_first() {
        let index = index(
            "2026-01-01",
            serde_json::json!([
                deepwiki(),
                { "id": "Bad Id", "name": "x", "description": "d",
                  "transport": { "type": "stdio", "command": "npx" } },
                { "id": "plain", "name": "Plain", "description": "d",
                  "transport": { "type": "http", "url": "http://insecure.example/mcp" } },
                { "id": "env", "name": "Env", "description": "d",
                  "transport": { "type": "stdio", "command": "npx",
                    "env_required": [{ "name": "lower_case" }] } },
                { "id": "nope", "name": "Nope", "description": "d",
                  "transport": { "type": "carrier-pigeon" } },
                { "id": "deepwiki", "name": "Second", "description": "d",
                  "transport": { "type": "http", "url": "https://x.example/mcp" } },
                { "id": "ok-stdio", "name": "Ok", "description": "d",
                  "transport": { "type": "stdio", "command": "uvx", "args": ["mcp-server-git"],
                    "env_required": [{ "name": "TOKEN_1", "description": "t" }] } }
            ]),
        );
        let ids: Vec<_> = index.valid().into_iter().map(|e| (e.id, e.name)).collect();
        assert_eq!(
            ids,
            vec![
                ("deepwiki".to_string(), "DeepWiki".to_string()),
                ("ok-stdio".to_string(), "Ok".to_string())
            ]
        );
    }

    #[test]
    fn cache_only_never_fetches_and_falls_back_to_bundled() {
        let tmp = Tmp::new();
        let (idx, fetched_at, source, warning) =
            choose_index(&tmp.0, true, true, 1_000, |_| panic!("no fetch")).unwrap();
        assert_eq!(source, "bundled");
        assert_eq!(fetched_at, 0);
        assert!(warning.is_none());
        assert_eq!(idx, bundled_index().unwrap());
    }

    #[test]
    fn a_failed_or_empty_fetch_keeps_the_cache_and_says_why() {
        let tmp = Tmp::new();
        // Newer than the bundled snapshot so the cache isn't overridden.
        let cached = index("2999-01-01", serde_json::json!([deepwiki()]));
        write_disk_cache(
            &tmp.0,
            &DiskCache {
                fetched_at: 0,
                etag: Some("\"e\"".into()),
                index: cached.clone(),
            },
        )
        .unwrap();
        let (idx, _, source, warning) =
            choose_index(&tmp.0, false, false, 10 * CACHE_TTL_SECS, |etag| {
                assert_eq!(
                    etag,
                    Some("\"e\""),
                    "a stale refresh revalidates with the ETag"
                );
                Err("Couldn't reach the catalog: offline".into())
            })
            .unwrap();
        assert_eq!((idx, source.as_str()), (cached.clone(), "cache"));
        assert_eq!(
            warning.as_deref(),
            Some("Couldn't reach the catalog: offline")
        );

        let (idx, _, source, warning) = choose_index(&tmp.0, true, false, 1, |etag| {
            assert_eq!(etag, None, "force skips the ETag");
            Ok(FetchOutcome::Updated {
                index: index("3000-01-01", serde_json::json!([])),
                etag: None,
            })
        })
        .unwrap();
        assert_eq!((idx, source.as_str()), (cached, "cache"));
        assert!(warning.unwrap().contains("no usable servers"));
    }

    #[test]
    fn a_fresh_remote_index_is_cached_and_a_fresh_cache_skips_the_network() {
        let tmp = Tmp::new();
        let remote = index("2999-06-01", serde_json::json!([deepwiki()]));
        let r = remote.clone();
        let (idx, fetched_at, source, _) = choose_index(&tmp.0, false, false, 500, move |_| {
            Ok(FetchOutcome::Updated {
                index: r,
                etag: Some("\"v2\"".into()),
            })
        })
        .unwrap();
        assert_eq!(
            (idx, fetched_at, source.as_str()),
            (remote.clone(), 500, "remote")
        );
        let (idx, _, source, _) = choose_index(&tmp.0, false, false, 600, |_| {
            panic!("fresh cache, no fetch")
        })
        .unwrap();
        assert_eq!((idx, source.as_str()), (remote, "cache"));
    }

    #[test]
    fn an_older_cache_loses_to_a_newer_bundled_snapshot() {
        let tmp = Tmp::new();
        write_disk_cache(
            &tmp.0,
            &DiskCache {
                fetched_at: 100,
                etag: None,
                index: index("2000-01-01", serde_json::json!([deepwiki()])),
            },
        )
        .unwrap();
        let (idx, _, source, _) =
            choose_index(&tmp.0, false, true, 200, |_| unreachable!()).unwrap();
        assert_eq!(source, "bundled");
        assert_eq!(idx, bundled_index().unwrap());
    }

    #[test]
    fn icon_owner_prefers_the_explicit_owner_then_the_repo() {
        let mut e: McpCatalogEntry = serde_json::from_value(deepwiki()).unwrap();
        assert_eq!(e.icon_owner(), None);
        e.repo = "microsoft/playwright-mcp".into();
        assert_eq!(e.icon_owner(), Some("microsoft"));
        assert_eq!(
            e.source_url(),
            "https://github.com/microsoft/playwright-mcp"
        );
        e.icon_owner = "CognitionAI".into();
        assert_eq!(e.icon_owner(), Some("CognitionAI"));
        e.icon_owner = "../etc".into();
        assert_eq!(e.icon_owner(), None);
    }

    #[test]
    fn icon_asset_is_a_safe_slug() {
        let entry = |icon: &str| {
            serde_json::from_value::<McpCatalogEntry>(serde_json::json!({
                "id": "playwright",
                "name": "Playwright",
                "description": "Browser",
                "repo": "microsoft/playwright-mcp",
                "icon": icon,
                "transport": { "type": "stdio", "command": "npx" }
            }))
            .unwrap()
        };
        assert_eq!(entry("playwright").icon_asset(), Some("playwright"));
        assert_eq!(entry("playwright").icon_owner(), Some("microsoft"));
        assert_eq!(entry("../etc").icon_asset(), None);
        assert_eq!(entry("HasCaps").icon_asset(), None);
        assert_eq!(entry(&"a".repeat(33)).icon_asset(), None);
        assert_eq!(entry("").icon_asset(), None);
    }
}
