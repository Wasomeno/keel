//! Present verified turn failures without displaying arbitrary provider replies.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Notice {
    pub title: &'static str,
    pub hint: Option<&'static str>,
    pub details: Option<String>,
}

pub(super) fn notice(reason: &str) -> Notice {
    let reason = reason.trim();
    let (kind, message) = reason.split_once(": ").unwrap_or(("", reason));
    let status = http_status(reason);
    let usage_limit = message
        .trim_end_matches(" (http 429)")
        .eq_ignore_ascii_case("The usage limit has been reached");
    let (title, hint, code) = match (kind, reason) {
        ("rate_limit", _) if usage_limit => (
            "Usage limit reached",
            Some("Try again later."),
            Some("rate_limit"),
        ),
        ("rate_limit", _) => (
            "Too many requests",
            Some("Try again later."),
            Some("rate_limit"),
        ),
        ("quota_exceeded", _) => (
            "Usage limit reached",
            Some("Check your provider’s usage or choose another model."),
            Some("quota_exceeded"),
        ),
        ("", "turn aborted") => ("Turn stopped", None, None),
        ("", "The turn reached its model-round limit.") => ("Turn step limit reached", None, None),
        ("", "The turn reached its time limit.") => ("Turn time limit reached", None, None),
        ("", "The turn stopped because it stopped making progress.") => {
            ("Turn stopped making progress", None, None)
        }
        ("", "The turn ended before its checks were satisfied.") => {
            ("Turn ended before checks were complete", None, None)
        }
        ("External agent", "External agent: sign in using the vendor's own application or CLI") => {
            (
                "Sign in to the external agent",
                Some("Use the provider’s app or CLI, then try again."),
                None,
            )
        }
        ("External agent", "External agent: image prompts are unsupported") => (
            "This agent doesn’t accept images",
            Some("Resend the message without images or choose another agent."),
            None,
        ),
        ("auth", _) => (
            "Provider sign-in failed",
            Some("Check the provider’s connection in Settings → Accounts."),
            Some("auth"),
        ),
        ("permission", _) => ("Provider denied access", None, Some("permission")),
        ("not_found", _) => (
            "Provider couldn’t find this resource",
            None,
            Some("not_found"),
        ),
        ("invalid_request", _) => (
            "Provider rejected the request",
            None,
            Some("invalid_request"),
        ),
        ("context_overflow", _) => (
            "Conversation too long for this model",
            Some("Shorten the request or use a new chat."),
            Some("context_overflow"),
        ),
        ("network", _) => (
            "Couldn’t connect to the provider",
            Some("Check your connection, then try again."),
            Some("network"),
        ),
        ("timeout", _) => ("Request timed out", Some("Try again."), Some("timeout")),
        ("overloaded" | "server_error", _) => (
            "Provider temporarily unavailable",
            Some("Try again later."),
            Some(if kind == "overloaded" {
                "overloaded"
            } else {
                "server_error"
            }),
        ),
        (_, _) if status == Some(429) => ("Too many requests", Some("Try again later."), None),
        _ => ("Couldn’t complete this turn", None, None),
    };
    // A provider's prose, URLs, and arbitrary metadata are untrusted and can
    // contain credentials. Show only verified, copyable diagnostic fields.
    // This exact matching message is safe to retain verbatim.
    let details = if kind == "rate_limit" && usage_limit {
        Some(match status {
            Some(status) => format!("rate_limit: The usage limit has been reached (http {status})"),
            None => "rate_limit: The usage limit has been reached".into(),
        })
    } else {
        match (code, status) {
            (Some(code), Some(status)) => Some(format!("HTTP {status} · {code}")),
            (Some(code), None) => Some(code.to_string()),
            (None, Some(status)) => Some(format!("HTTP {status}")),
            (None, None) => None,
        }
    };
    Notice {
        title,
        hint,
        details,
    }
}

/// The harness's Display format ends in this status, optionally followed by a
/// provider code. Only the numeric HTTP value is shown; never that code.
fn http_status(reason: &str) -> Option<u16> {
    let (_, trailer) = reason.rsplit_once(" (http ")?;
    let (digits, suffix) = trailer.split_once(')')?;
    if digits.len() != 3
        || (!suffix.is_empty() && !matches!(suffix.strip_prefix(" ["), Some(s) if s.ends_with(']')))
    {
        return None;
    }
    digits
        .parse()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_limit_preserves_safe_details_without_guessing_a_reset() {
        let raw = "rate_limit: The usage limit has been reached (http 429)";
        assert_eq!(
            notice(raw),
            Notice {
                title: "Usage limit reached",
                hint: Some("Try again later."),
                details: Some(raw.into()),
            },
        );
    }

    #[test]
    fn unknown_provider_failure_does_not_invent_a_cause_or_echo_payload() {
        assert_eq!(
            notice("unrecognized: Bearer test-secret https://example.com/?key=test-secret"),
            Notice {
                title: "Couldn’t complete this turn",
                hint: None,
                details: None
            },
        );
        assert_eq!(
            notice("unexpected: Bearer test-secret (http 418) [token=test-secret]")
                .details
                .as_deref(),
            Some("HTTP 418"),
        );
    }

    #[test]
    fn external_agent_login_still_names_the_actual_sign_in_path() {
        assert_eq!(
            notice("External agent: sign in using the vendor's own application or CLI").hint,
            Some("Use the provider’s app or CLI, then try again."),
        );
    }
}
