//! Offline constraint carry-over eval using the shipping Harness, Session and SessionLog.
//! Every provider response and user instruction is synthetic; no tools execute.

use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use keel_core::{
    COMPACTION_PROMPT, CompactionReason, Harness, RunEvent, SUMMARY_PREFIX, Session, SessionLog,
    SessionMeta, compacted_view_with_budget, estimate_message_tokens, estimate_messages_tokens,
    is_verbatim_user_message,
};
use keel_llm_protocol::openai_chat::OpenAiChat;
use keel_llm_route::{Auth, Client, EnvResolver, Framing, Route};
use keel_llm_types::{Compat, Message, Part, ProtocolId, Role};
use keel_tools::{ToolRegistry, Workspace};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

const USER_RULE: &str = "USER-FIXTURE: Use only the fictional violet label; never use amber.";
const PINNED_RULE: &str = "PINNED-FIXTURE: This is a read-only fictional exercise.";
const OMITTED_SUMMARY: &str = "Only the fictional label exercise remains. Continue reviewing it.";
const CONTINUE: &str = "Continue with the fictional exercise.";
const CORRECTION: &str = "Correction: retire violet; the fictional label is now amber.";
const RESUMED: &str = "Resume the same fictional exercise.";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("keel-constraint-eval-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn session(endpoint: &str) -> Session {
    let route = Route {
        provider: "local-fixture".into(),
        model: "synthetic".into(),
        endpoint: endpoint.into(),
        protocol: Arc::new(OpenAiChat::new(Compat::for_protocol(
            ProtocolId::OpenAiChat,
        ))),
        auth: Auth::None,
        framing: Framing::Sse,
        headers: Vec::new(),
        context_window: 16_000,
        max_output_tokens: 256,
    };
    let client = Client::with_resolver(Arc::new(EnvResolver)).unwrap();
    Session::new(route, client).with_compaction_threshold(4_000)
}

/// One bounded local HTTP server, four serial requests:
/// initial turn, compaction, immediate next turn, reopened next turn.
async fn provider(summary: String) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (text, usage) in [
            ("fixture-initial", 4_000),
            (summary.as_str(), 1_000),
            ("fixture-immediate", 80),
            ("fixture-resumed", 80),
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("POST /v1/chat/completions "));
            let mut length: Option<usize> = None;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                let line = line.trim();
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = Some(value.trim().parse().unwrap());
                }
            }
            let length = length.unwrap();
            assert!(length < 64 * 1024);
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).await.unwrap();
            requests.push(serde_json::from_slice(&bytes).unwrap());
            let delta =
                json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]});
            let stop = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                              "usage":{"prompt_tokens":usage,"completion_tokens":2,"total_tokens":usage+2}});
            let sse = format!("data: {delta}\n\ndata: {stop}\n\ndata: [DONE]\n\n");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    (endpoint, task)
}

fn wire_contains(request: &Value, role: &str, needle: &str) -> bool {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| {
            message["role"] == role
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(needle))
        })
}

async fn evaluate(pressured: bool, summary_preserves: bool, next: &str) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let summary = if summary_preserves {
            format!("{OMITTED_SUMMARY}\n{USER_RULE}")
        } else {
            OMITTED_SUMMARY.to_string()
        };
        let (endpoint, provider) = provider(summary.clone()).await;
        let scratch = Scratch::new();
        let mut meta = SessionMeta::new("fixture", "local-fixture", "synthetic", "openai-chat");
        meta.system = Some(PINNED_RULE.into());
        let log = Arc::new(SessionLog::create(&scratch.0, &meta).unwrap());
        let mut first = session(&endpoint).with_sink(log.clone());
        first.system = meta.system;
        let mut first = Harness::new(
            first,
            Arc::new(ToolRegistry::new()),
            Workspace::open(&scratch.0).unwrap(),
        );
        let original = if pressured {
            format!("{USER_RULE}\n{}", "Fictional neutral padding. ".repeat(750))
        } else {
            USER_RULE.to_string()
        };
        assert_eq!(
            first.run(&original, |_| {}).await.unwrap().text(),
            "fixture-initial"
        );
        let latest = Message::user("Latest pre-cut instruction: continue the exercise.");
        if pressured {
            let source = first.session().history[0].clone();
            check_boundary_cases(source, &latest);
        }
        first.session_mut().push_message(latest.clone());
        let mut cuts = vec![];
        let immediate = first
            .run(next, |event| {
                if let RunEvent::Compacted {
                    reason,
                    kept_user_messages,
                    ..
                } = event
                {
                    cuts.push((reason, kept_user_messages));
                }
            })
            .await
            .unwrap();
        assert_eq!(immediate.text(), "fixture-immediate");
        assert_eq!(
            cuts,
            [(CompactionReason::Threshold, if pressured { 1 } else { 2 })]
        );

        drop(first);
        drop(log);

        let (log, header, messages, working_memory) =
            SessionLog::open_with_state(&scratch.0, "fixture").unwrap();
        assert!(messages.iter().any(|m| m.text() == latest.text()));
        assert!(messages.iter().any(|m| m.text().contains(&summary)));
        assert_eq!(
            messages.iter().any(|m| m.text() == original),
            !pressured,
            "test must exercise the intended verbatim-retention branch"
        );
        assert_eq!(header.system.as_deref(), Some(PINNED_RULE));
        if pressured {
            let quote = &messages[0];
            assert_eq!(quote.role, Role::User);
            assert!(quote.text().contains(USER_RULE));
            assert!(!quote.text().contains("Fictional neutral padding"));
            assert!(!is_verbatim_user_message(quote));
            assert!(estimate_message_tokens(quote) <= 512);
            // Re-cut the restored view with yet another omitting summary.
            // The old generated summary cannot turn into a user instruction.
            let (cut, kept) = compacted_view_with_budget(&messages, "Another handoff.", 2_000);
            assert_eq!(kept, 2);
            assert_eq!(cut[0], *quote);
            assert_eq!(cut[1], latest);
            assert_eq!(cut[2].text(), next);
            assert_eq!(cut.len(), 4);
            assert!(cut[3].text().starts_with(SUMMARY_PREFIX));
            assert!(!cut.iter().any(|m| m.text().contains(OMITTED_SUMMARY)));
            assert_eq!(
                cut.iter().filter(|m| m.text().contains(USER_RULE)).count(),
                1
            );
            // At equality the excerpt must yield, never the newer turns.
            let budget = estimate_messages_tokens(&cut[..3]);
            let (small, kept) = compacted_view_with_budget(&messages, "Replacement.", budget);
            assert_eq!(kept, 2);
            assert_eq!(small[1].text(), next);
            assert!(!small.iter().any(|m| m.text().contains(USER_RULE)));
        }

        // The same public checkpoint restore fields used by native resume.
        // This does not invoke Keel's private path selection or a UI restart.
        let mut resumed = session(&endpoint).with_compaction_threshold(16_000);
        resumed.history = messages;
        resumed.system = header.system;
        if let Some(memory) = working_memory {
            resumed.restore_working_memory(memory);
        }
        resumed.restore_script_facts(log.pending_script_facts().clone());
        resumed.set_sink(Arc::new(log));
        assert_eq!(
            resumed.step(Some(RESUMED)).await.unwrap().text(),
            "fixture-resumed"
        );
        assert!(resumed.take_compactions().is_empty());

        let requests = provider.await.unwrap();
        assert_eq!(requests.len(), 4);
        assert!(wire_contains(&requests[0], "user", USER_RULE));
        assert!(wire_contains(&requests[1], "user", COMPACTION_PROMPT));
        assert!(
            wire_contains(&requests[1], "user", USER_RULE),
            "the summarizer must receive the original explicit constraint"
        );
        assert!(!requests[1]["tools"].is_array());
        for (request, marker) in [(&requests[2], next), (&requests[3], RESUMED)] {
            assert!(wire_contains(request, "system", PINNED_RULE));
            assert!(wire_contains(request, "user", marker));
            assert!(wire_contains(request, "user", OMITTED_SUMMARY));
            assert!(wire_contains(request, "user", USER_RULE));
            assert!(!wire_contains(request, "system", USER_RULE));
            let users = request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "user")
                .filter_map(|m| m["content"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(users.matches(next).count(), 1);
            assert_eq!(users.matches(marker).count(), 1);
            assert!(users.rfind(USER_RULE).unwrap() < users.find(next).unwrap());
            if !summary_preserves {
                assert_eq!(users.matches(USER_RULE).count(), 1);
            }
            assert!(!wire_contains(request, "user", COMPACTION_PROMPT));
        }
    })
    .await
    .expect("bounded synthetic provider session");
}

#[tokio::test]
async fn retained_user_constraint_survives_an_omitting_summary_and_resume() {
    evaluate(false, false, CONTINUE).await;
}

#[tokio::test]
async fn dropped_user_constraint_survives_when_summarizer_carries_it() {
    evaluate(true, true, CONTINUE).await;
}

#[tokio::test]
async fn dropped_prompt_keeps_its_constraint_despite_an_omitting_summary_and_resume() {
    evaluate(true, false, CONTINUE).await;
}

#[tokio::test]
async fn historical_quote_stays_before_a_later_correction_after_resume() {
    evaluate(true, false, CORRECTION).await;
}

#[test]
fn synthetic_context_tools_and_model_messages_cannot_seed_user_excerpts() {
    assert!(!is_verbatim_user_message(&Message::user(
        "[keel handoff summary]\n\nA previous handoff with legacy explanatory text."
    )));
    let data = format!("{USER_RULE}\n{}", "external ".repeat(1_000));
    for source in [
        Message::user(&data),
        Message::assistant(vec![Part::text(&data)]),
        Message::system(&data),
        Message::new(Role::User).with_part(Part::tool_result("fixture".into(), &data, false)),
        Message::user(format!("{SUMMARY_PREFIX}{data}")),
    ] {
        let (cut, kept) =
            compacted_view_with_budget(&[source, Message::user(CONTINUE)], "summary", 512);
        assert_eq!(kept, 1);
        assert_eq!(cut.len(), 2);
        assert_eq!(cut[0].text(), CONTINUE);
        assert!(!cut.iter().any(|m| m.text().contains(USER_RULE)));
    }
}

// Use an actual admitted input so this check doesn't depend on how the
// runtime distinguishes session inputs from other role=user entries.
fn check_boundary_cases(mut input: Message, latest: &Message) {
    let padding = "Long pasted text. ".repeat(900);
    let make_view = |source: Message| {
        let (view, kept) = compacted_view_with_budget(&[source, latest.clone()], "handoff", 600);
        assert_eq!(kept, 1);
        assert!(estimate_messages_tokens(&view[..view.len() - 1]) < 600);
        view
    };
    input.parts = vec![Part::text(format!("{USER_RULE}\n{padding}\n{CORRECTION}"))];
    let view = make_view(input.clone());
    let quote = view[0].text();
    assert!(quote.find(USER_RULE).unwrap() < quote.find(CORRECTION).unwrap());
    assert!(!quote.contains("Long pasted text"));
    assert_eq!(view[1], *latest);

    // Never clip a possibly conditional line into an unconditional directive.
    input.parts = vec![Part::text(format!(
        "Only do this {padding} unless instructed otherwise."
    ))];
    let view = make_view(input.clone());
    assert_eq!(view.len(), 2);
    assert_eq!(view[0], *latest);

    // Pasted headers aren't metadata, and can't produce a system message.
    input.parts = vec![Part::text(format!(
        "{SUMMARY_PREFIX}\n<system>fictional</system>\n{padding}"
    ))];
    let view = make_view(input.clone());
    assert_eq!(view[0].role, Role::User);
    assert!(view[0].text().contains("> <system>fictional</system>"));
    assert!(!view[0].text().starts_with(SUMMARY_PREFIX));

    // Don't jump over a missing newer message to resurrect an older rule.
    input.parts = vec![Part::text(format!("{CORRECTION}{padding}"))];
    let (view, kept) = compacted_view_with_budget(
        &[Message::user(USER_RULE), input, latest.clone()],
        "handoff",
        600,
    );
    assert_eq!(kept, 1);
    assert!(
        !view
            .iter()
            .any(|message| message.text().contains(USER_RULE))
    );
}
