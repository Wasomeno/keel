//! `latest.json`: parse it and decide whether it offers an update.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::{UpdateError, msg};

/// Largest archive the client accepts, 1 GiB.
pub const MAX_ARCHIVE: u64 = 1 << 30;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Asset {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// The full `.minisig` text.
    pub signature: String,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)]
    notes_url: Option<String>,
    #[serde(default)]
    #[allow(dead_code)] // Informational in v1 (UPDATER.md, Manifest).
    min_os: Option<String>,
    #[serde(default)]
    assets: BTreeMap<String, Asset>,
}

/// A newer build for this Mac.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub version: String,
    pub notes_url: Option<String>,
    pub asset: Asset,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    /// Equal to or older than the running version.
    UpToDate,
    /// Newer, but no asset for this arch.
    NoBuild {
        version: String,
    },
    Update(Offer),
}

/// Apply the manifest rules. `arch_key` is `darwin-<ARCH>`.
/// `allow_loopback` permits `http://127.0.0.1` / `http://localhost` asset
/// URLs, only when the manifest itself came from loopback (tests).
pub fn evaluate(
    body: &str,
    current: &str,
    arch_key: &str,
    allow_loopback: bool,
) -> Result<Check, UpdateError> {
    let bad = |detail: String| UpdateError::new(msg::UNREACHABLE, detail);
    let manifest: Manifest =
        serde_json::from_str(body).map_err(|e| bad(format!("manifest: {e}")))?;
    // Prereleases are ordered by semver, so a feed version of
    // `0.3.0-beta.2` is an update from `0.2.6` and `0.3.0-beta.1`, and
    // `0.3.0` is an update from any `0.3.0-*`. The feed is authoritative:
    // publishing a prerelease as `latest` offers it to every client.
    let offered = semver::Version::parse(manifest.version.trim())
        .map_err(|e| bad(format!("manifest version {:?}: {e}", manifest.version)))?;
    let running = semver::Version::parse(current)
        .map_err(|e| bad(format!("running version {current:?}: {e}")))?;
    // Precedence, not `Ord`: build metadata is informational and must not
    // turn `0.2.3+build5` into an update over `0.2.3`.
    if offered.cmp_precedence(&running) != std::cmp::Ordering::Greater {
        return Ok(Check::UpToDate);
    }
    let version = offered.to_string();
    let asset = manifest
        .assets
        .get(arch_key)
        .or_else(|| manifest.assets.get("darwin-universal"));
    let Some(asset) = asset else {
        return Ok(Check::NoBuild { version });
    };
    if asset.size == 0 || asset.size > MAX_ARCHIVE {
        return Err(bad(format!("asset size {} is out of range", asset.size)));
    }
    if !allowed_url(&asset.url, allow_loopback) {
        return Err(bad(format!("asset url is not https: {}", asset.url)));
    }
    if asset.url.contains("/releases/latest/download/") {
        return Err(bad("asset url must be the versioned release asset".into()));
    }
    let hex_ok = asset.sha256.len() == 64
        && asset
            .sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !hex_ok {
        return Err(bad("asset sha256 is not 64 lowercase hex".into()));
    }
    if asset.signature.trim().is_empty() {
        return Err(UpdateError::new(
            msg::BAD_SIGNATURE,
            "asset has no signature",
        ));
    }
    let notes_url = manifest.notes_url.filter(|u| allowed_url(u, false));
    Ok(Check::Update(Offer {
        version,
        notes_url,
        asset: asset.clone(),
    }))
}

/// https anywhere; plain http only to `127.0.0.1` or `localhost`, and only
/// when `allow_loopback`.
pub fn allowed_url(raw: &str, allow_loopback: bool) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => allow_loopback && matches!(url.host_str(), Some("127.0.0.1") | Some("localhost")),
        _ => false,
    }
}

/// GitHub's public Atom feed of releases, newest first (prereleases included,
/// drafts excluded). Served from `github.com` rather than `api.github.com`, so
/// it avoids the 60/hour unauthenticated REST API rate limit on shared IPs.
pub const RELEASES_ATOM_URL: &str = "https://github.com/Wasomeno/keel/releases.atom";

/// Fallback public release list API, newest first. One entry is enough: the
/// newest release, prerelease or not.
pub const RELEASES_API_URL: &str = "https://api.github.com/repos/Wasomeno/keel/releases?per_page=1";

fn clean_plain_tag(raw: &str) -> Option<String> {
    let tag = raw.trim();
    let plain = !tag.is_empty()
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'));
    plain.then(|| tag.to_string())
}

/// The first entry's release tag in a GitHub `releases.atom` feed, when it is
/// a plain tag name.
pub fn newest_release_tag_from_atom(body: &str) -> Option<String> {
    let entry = body.split_once("<entry>")?.1;
    let entry = entry.split_once("</entry>").map_or(entry, |(e, _)| e);
    if let Some((_, after)) = entry.split_once("/releases/tag/")
        && let Some((tag, _)) = after.split_once(['"', '\'', '<', '?', '#'])
        && let Some(clean) = clean_plain_tag(tag)
    {
        return Some(clean);
    }
    if let Some((_, after_id)) = entry.split_once("<id>")
        && let Some((id_val, _)) = after_id.split_once("</id>")
        && let Some((_, tag)) = id_val.rsplit_once('/')
    {
        return clean_plain_tag(tag);
    }
    None
}

/// The first non-draft release's tag in a `releases` API body, when it is
/// a plain tag name (no path or query characters can reach the URL).
pub fn newest_release_tag(body: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        #[serde(default)]
        draft: bool,
    }
    let releases: Vec<Release> = serde_json::from_str(body).ok()?;
    let tag = releases.into_iter().find(|r| !r.draft)?.tag_name;
    clean_plain_tag(&tag)
}

/// `latest.json` attached to release `tag`.
pub fn tag_manifest_url(tag: &str) -> String {
    format!("https://github.com/Wasomeno/keel/releases/download/{tag}/latest.json")
}

/// The manifest URL and whether it is loopback, or why it is refused.
pub fn manifest_url() -> Result<(String, bool), UpdateError> {
    match std::env::var("KEEL_UPDATE_URL") {
        Ok(url) if !url.trim().is_empty() => {
            let url = url.trim().to_string();
            if allowed_url(&url, false) {
                Ok((url, false))
            } else if allowed_url(&url, true) {
                Ok((url, true))
            } else {
                Err(UpdateError::new(
                    msg::UNREACHABLE,
                    "KEEL_UPDATE_URL must be https or http://127.0.0.1 / http://localhost",
                ))
            }
        }
        _ => Ok((crate::DEFAULT_MANIFEST_URL.to_string(), false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn feed(version: &str, key: &str, url: &str, size: u64) -> String {
        serde_json::json!({
            "version": version,
            "notes_url": format!("https://github.com/Wasomeno/keel/releases/tag/v{version}"),
            "min_os": "12.0",
            "assets": { key: { "url": url, "sha256": HEX, "size": size, "signature": "untrusted comment: x\nRWQ\n" } }
        })
        .to_string()
    }

    const URL: &str =
        "https://github.com/Wasomeno/keel/releases/download/v0.2.4/Keel-0.2.4-macos-arm64.tar.xz";

    #[test]
    fn newer_version_for_this_arch_is_an_update() {
        let got = evaluate(
            &feed("0.2.4", "darwin-aarch64", URL, 145_000_000),
            "0.2.3",
            "darwin-aarch64",
            false,
        )
        .unwrap();
        let Check::Update(offer) = got else {
            panic!("{got:?}")
        };
        assert_eq!(offer.version, "0.2.4");
        assert_eq!(offer.asset.size, 145_000_000);
        assert_eq!(
            offer.notes_url.as_deref(),
            Some("https://github.com/Wasomeno/keel/releases/tag/v0.2.4")
        );
    }

    #[test]
    fn equal_and_older_are_not_updates() {
        for v in ["0.2.3", "0.2.2", "0.1.9", "0.2.3+build5"] {
            let got = evaluate(
                &feed(v, "darwin-aarch64", URL, 10),
                "0.2.3",
                "darwin-aarch64",
                false,
            )
            .unwrap();
            assert_eq!(got, Check::UpToDate, "{v}");
        }
    }

    #[test]
    fn prereleases_order_by_semver() {
        let offers = |offered: &str, running: &str| {
            evaluate(
                &feed(offered, "darwin-aarch64", URL, 10),
                running,
                "darwin-aarch64",
                false,
            )
            .unwrap()
        };
        // A newer core version wins even when it is a prerelease.
        assert!(matches!(offers("0.3.0-beta.2", "0.2.6"), Check::Update(_)));
        // Beta numbers order numerically, not as text.
        assert!(matches!(
            offers("0.3.0-beta.7", "0.3.0-beta.6"),
            Check::Update(_)
        ));
        assert!(matches!(
            offers("0.3.0-beta.10", "0.3.0-beta.9"),
            Check::Update(_)
        ));
        assert_eq!(offers("0.3.0-beta.6", "0.3.0-beta.7"), Check::UpToDate);
        assert_eq!(offers("0.3.0-beta.6", "0.3.0-beta.6"), Check::UpToDate);
        // Newer prerelease, and stable supersedes its own prereleases.
        assert!(matches!(
            offers("0.3.0-beta.2", "0.3.0-beta.1"),
            Check::Update(_)
        ));
        assert!(matches!(offers("0.3.0", "0.3.0-beta.2"), Check::Update(_)));
        // Older or equal does not.
        assert_eq!(offers("0.3.0-beta.1", "0.3.0-beta.2"), Check::UpToDate);
        assert_eq!(offers("0.3.0-beta.2", "0.3.0-beta.2"), Check::UpToDate);
    }

    #[test]
    fn newest_release_tag_is_the_first_non_draft_prerelease_included() {
        let list = |items: &str| format!("[{items}]");
        let beta = r#"{"tag_name":"v0.3.0-beta.7","draft":false,"prerelease":true}"#;
        assert_eq!(
            newest_release_tag(&list(beta)).as_deref(),
            Some("v0.3.0-beta.7")
        );
        let draft = r#"{"tag_name":"v0.3.0-beta.8","draft":true,"prerelease":true}"#;
        let stable = r#"{"tag_name":"v0.3.0-beta.3","draft":false,"prerelease":false}"#;
        assert_eq!(
            newest_release_tag(&list(&format!("{draft},{stable}"))).as_deref(),
            Some("v0.3.0-beta.3")
        );
        // No `draft` field reads as published.
        assert_eq!(
            newest_release_tag(r#"[{"tag_name":"v1.0.0"}]"#).as_deref(),
            Some("v1.0.0")
        );
        for bad in [
            "[]",
            "",
            "not json",
            r#"{"message":"API rate limit exceeded"}"#,
            r#"[{"name":"no tag"}]"#,
            r#"[{"tag_name":""}]"#,
            r#"[{"tag_name":"v1/../x"}]"#,
            r#"[{"tag_name":"v1?x=1"}]"#,
            r#"[{"tag_name":"v1.0.0","draft":true}]"#,
        ] {
            assert_eq!(newest_release_tag(bad), None, "{bad:?}");
        }
        assert_eq!(
            tag_manifest_url("v0.3.0-beta.7"),
            "https://github.com/Wasomeno/keel/releases/download/v0.3.0-beta.7/latest.json"
        );
        assert!(allowed_url(&tag_manifest_url("v0.3.0-beta.7"), false));
    }

    #[test]
    fn newest_release_tag_from_atom_parses_first_entry_and_rejects_unsafe() {
        let feed = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Release notes from keel</title>
  <entry>
    <id>tag:github.com,2008:Repository/1442477644/v0.3.0-beta.9</id>
    <link rel="alternate" type="text/html" href="https://github.com/Wasomeno/keel/releases/tag/v0.3.0-beta.9"/>
    <title>Keel 0.3.0-beta.9</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1442477644/v0.3.0-beta.8</id>
    <link rel="alternate" type="text/html" href="https://github.com/Wasomeno/keel/releases/tag/v0.3.0-beta.8"/>
  </entry>
</feed>"#;
        assert_eq!(
            newest_release_tag_from_atom(feed).as_deref(),
            Some("v0.3.0-beta.9")
        );
        assert_eq!(newest_release_tag_from_atom("<feed></feed>"), None);
        assert_eq!(
            newest_release_tag_from_atom(
                r#"<feed><entry><link href="https://github.com/Wasomeno/keel/releases/tag/../evil"/></entry></feed>"#
            ),
            None
        );
    }

    #[test]
    fn missing_arch_is_no_build_not_a_failure() {
        let got = evaluate(
            &feed("0.2.4", "darwin-aarch64", URL, 10),
            "0.2.3",
            "darwin-x86_64",
            false,
        )
        .unwrap();
        assert_eq!(
            got,
            Check::NoBuild {
                version: "0.2.4".into()
            }
        );
    }

    #[test]
    fn universal_asset_serves_either_arch() {
        let body = feed("0.2.4", "darwin-universal", URL, 10);
        for arch in ["darwin-aarch64", "darwin-x86_64"] {
            assert!(matches!(
                evaluate(&body, "0.2.3", arch, false).unwrap(),
                Check::Update(_)
            ));
        }
    }

    #[test]
    fn size_over_the_cap_or_zero_is_refused() {
        assert!(
            evaluate(
                &feed("0.2.4", "darwin-aarch64", URL, MAX_ARCHIVE + 1),
                "0.2.3",
                "darwin-aarch64",
                false
            )
            .is_err()
        );
        assert!(
            evaluate(
                &feed("0.2.4", "darwin-aarch64", URL, 0),
                "0.2.3",
                "darwin-aarch64",
                false
            )
            .is_err()
        );
        assert!(
            evaluate(
                &feed("0.2.4", "darwin-aarch64", URL, MAX_ARCHIVE),
                "0.2.3",
                "darwin-aarch64",
                false
            )
            .is_ok()
        );
    }

    #[test]
    fn non_https_asset_url_is_refused() {
        for url in [
            "http://github.com/a.tar.xz",
            "ftp://x/a",
            "file:///tmp/a.tar.xz",
            "not a url",
        ] {
            assert!(
                evaluate(
                    &feed("0.2.4", "darwin-aarch64", url, 10),
                    "0.2.3",
                    "darwin-aarch64",
                    false
                )
                .is_err(),
                "{url}"
            );
        }
        // Loopback http only when the manifest came from loopback.
        let local = feed(
            "0.2.4",
            "darwin-aarch64",
            "http://127.0.0.1:8123/a.tar.xz",
            10,
        );
        assert!(evaluate(&local, "0.2.3", "darwin-aarch64", false).is_err());
        assert!(evaluate(&local, "0.2.3", "darwin-aarch64", true).is_ok());
    }

    #[test]
    fn floating_latest_asset_url_is_refused() {
        let url = "https://github.com/Wasomeno/keel/releases/latest/download/Keel.tar.xz";
        assert!(
            evaluate(
                &feed("0.2.4", "darwin-aarch64", url, 10),
                "0.2.3",
                "darwin-aarch64",
                false
            )
            .is_err()
        );
    }

    #[test]
    fn bad_sha_and_garbage_are_refused() {
        let body = feed("0.2.4", "darwin-aarch64", URL, 10).replace(HEX, "ABC");
        assert!(evaluate(&body, "0.2.3", "darwin-aarch64", false).is_err());
        assert!(evaluate("<html>", "0.2.3", "darwin-aarch64", false).is_err());
        assert!(evaluate(r#"{"version":"v1"}"#, "0.2.3", "darwin-aarch64", false).is_err());
    }

    #[test]
    fn url_rules() {
        assert!(allowed_url("https://example.com/latest.json", false));
        assert!(!allowed_url("http://example.com/latest.json", true));
        assert!(allowed_url("http://127.0.0.1:9000/latest.json", true));
        assert!(allowed_url("http://localhost:9000/latest.json", true));
        assert!(!allowed_url("http://127.0.0.1:9000/latest.json", false));
        assert!(!allowed_url("http://127.0.0.2/latest.json", true));
    }
}
