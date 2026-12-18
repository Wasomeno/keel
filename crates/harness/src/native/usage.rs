//! Read-only provider limits. Credentials and raw responses never cross the RPC boundary.
use keel_proto::rpc::UsageWindow;
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub async fn provider_usage(provider: &str) -> Vec<UsageWindow> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let data = match provider {
        "acp_claude" => claude_snapshot(now),
        "openai" | "acp_factory" => fetch(provider, now).await,
        _ => None,
    };
    data.map(|v| parse(provider, &v, now)).unwrap_or_default()
}

async fn fetch(provider: &str, now: u64) -> Option<Value> {
    let client = keel_llm_route::default_http_client().ok()?;
    let request = match provider {
        "openai" => {
            let tokens = super::credential_store()?.get_oauth("openai").ok()??;
            if tokens.is_expired(now, 0) {
                return None;
            }
            // Use the same signed-in account as Keel's Codex Responses route.
            let mut req = client
                .get("https://chatgpt.com/backend-api/wham/usage")
                .bearer_auth(&tokens.access_token);
            if let Some(id) = keel_llm_route::extract_chatgpt_account_id(&tokens.access_token) {
                req = req.header("ChatGPT-Account-Id", id);
            }
            req
        }
        "acp_factory" => {
            let key = ["FACTORY_BEARER_TOKEN", "FACTORY_API_KEY"]
                .into_iter()
                .filter_map(|name| std::env::var(name).ok())
                .find(|s| !s.trim().is_empty())?;
            client
                .get("https://api.factory.ai/api/billing/limits")
                .bearer_auth(key.trim())
        }
        _ => return None,
    };
    let mut response = request.timeout(Duration::from_secs(6)).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 256 * 1024 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

// Claude Code can publish a small, opt-in status line snapshot. Never read its auth files.
fn claude_snapshot(now: u64) -> Option<Value> {
    let path =
        std::path::PathBuf::from(std::env::var_os("HOME")?).join(".cache/keel/claude-usage.json");
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 4096 {
        return None;
    }
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (now.checked_sub(v["observed_at"].as_u64()?)? <= 300).then_some(v)
}

fn parse(provider: &str, data: &Value, now: u64) -> Vec<UsageWindow> {
    let mut windows = Vec::new();
    let mut add = |label: String, value: &Value, reset: Option<u64>| {
        if let Some(used) = value.as_f64()
            && (0.0..=100.0).contains(&used)
            && reset.is_none_or(|at| at > now)
        {
            windows.push(UsageWindow {
                label,
                used_percent: used,
                resets_at: reset,
            });
        }
    };
    match provider {
        "openai" => {
            for key in ["primary_window", "secondary_window"] {
                let w = &data["rate_limit"][key];
                let label = match w["limit_window_seconds"].as_u64() {
                    Some(604800) => "Weekly".into(),
                    Some(86400) => "Daily".into(),
                    Some(3600) => "1 hour".into(),
                    Some(n) if n > 0 && n % 3600 == 0 => format!("{} hours", n / 3600),
                    Some(n) if n > 0 && n % 60 == 0 => format!("{} min", n / 60),
                    _ => continue,
                };
                add(label, &w["used_percent"], w["reset_at"].as_u64());
            }
        }
        "acp_factory" => {
            for (pool, title) in [("standard", "Standard"), ("core", "Core")] {
                for (key, duration) in [
                    ("fiveHour", "5h"),
                    ("weekly", "weekly"),
                    ("monthly", "monthly"),
                ] {
                    let w = &data["limits"][pool][key];
                    if w["unlimited"] == true {
                        continue;
                    }
                    let reset = w["secondsRemaining"]
                        .as_u64()
                        .and_then(|s| now.checked_add(s));
                    add(format!("{title} · {duration}"), &w["usedPercent"], reset);
                }
            }
        }
        "acp_claude" => {
            for (key, label) in [
                ("five_hour", "5 hours"),
                ("seven_day", "Weekly"),
                ("spend_limit", "Spend limit"),
            ] {
                let w = &data["rate_limits"][key];
                add(label.into(), &w["used_percentage"], w["resets_at"].as_u64());
            }
        }
        _ => {}
    }
    windows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    #[ignore = "requires an explicit KEEL_CREDENTIALS path and a live ChatGPT subscription"]
    async fn live_chatgpt_usage() {
        assert!(std::env::var_os("KEEL_CREDENTIALS").is_some_and(|v| !v.is_empty()));
        let windows = provider_usage("openai").await;
        assert!(!windows.is_empty(), "No current ChatGPT windows returned");
        assert!(windows.iter().any(|window| window.resets_at.is_some()));
    }

    #[test]
    fn provider_usage_preserves_real_windows_and_discards_invalid_data() {
        let limits = parse(
            "openai",
            &json!({"rate_limit":{
                "primary_window":{"limit_window_seconds":18000,"used_percent":27.5,"reset_at":200},
                "secondary_window":{"limit_window_seconds":604800,"used_percent":100,"reset_at":300}
            }}),
            100,
        );
        assert_eq!(limits[0].label, "5 hours");
        assert_eq!(limits[0].used_percent, 27.5);
        assert_eq!(limits[1].label, "Weekly");
        let factory = parse(
            "acp_factory",
            &json!({"limits":{
                "standard":{"fiveHour":{"usedPercent":0,"unlimited":true},"weekly":{"usedPercent":52,"secondsRemaining":60}},
                "core":{"monthly":{"usedPercent":0,"secondsRemaining":null}}
            }}),
            100,
        );
        assert_eq!(factory.len(), 2);
        assert_eq!(factory[0].resets_at, Some(160));
        assert_eq!(factory[1].resets_at, None);
        let claude = parse(
            "acp_claude",
            &json!({"rate_limits":{
                "five_hour":{"used_percentage":40,"resets_at":90},
                "seven_day":{"used_percentage":84.5,"resets_at":400},
                "spend_limit":{"used_percentage":101}
            }}),
            100,
        );
        assert_eq!(claude.len(), 1);
        assert_eq!(claude[0].resets_at, Some(400));
        assert!(parse("openai", &json!({"usage":{"input_tokens":123}}), 100).is_empty());
    }
}
