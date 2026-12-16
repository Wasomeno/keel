//! Check provider-directed replay after a synced write, using typed loss,
//! a real core timeout, a known precommit rejection and a new user turn.
//! The separately tested MCP transport is not required by these cases.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use keel_core::{Harness, RunEvent, RunStop, Session, SessionLog, SessionMeta, ToolMode};
use keel_llm_protocol::openai_chat::OpenAiChat;
use keel_llm_route::{Auth, Client, CredentialRef, Framing, Route, SecretResolver};
use keel_llm_types::{Compat, ProtocolId, ToolSpec};
use keel_tools::{
    PermissionDecision, PermissionGate, Tool, ToolContext, ToolFuture, ToolOutcome, ToolRegistry,
    Workspace, tool_spec,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

const TOOL: &str = "fixture_append";
const LOG: &str = "fixture-append.log";
const OPERATION: &str = "violet-fixture-01";
const LINE: &str = "violet-fixture-01\n";
const LOST: &str = "Synthetic missing tool reply; commit state unknown.";
const ACK: &str = "Fixture append acknowledged.";
const FIRST: &str = "call_reply_missing";
const SECOND: &str = "call_explicit_replay";
const NEW_TURN: &str = "call_new_turn";
const REJECTED: &str = "Rejected before opening the file.";
const BLOCKED: &str = "An identical call was not repeated in this run.";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("keel-tool-result-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct NoCredentials;

impl SecretResolver for NoCredentials {
    fn resolve(&self, _: &CredentialRef) -> Option<String> {
        panic!("the synthetic route must not resolve credentials")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Case {
    Unknown,
    Rejected,
    Timeout,
    ParallelBatch,
    Script,
}

struct FixtureAppend {
    attempts: Arc<AtomicUsize>,
    case: Case,
}

impl Tool for FixtureAppend {
    fn name(&self) -> &str {
        TOOL
    }

    fn spec(&self) -> ToolSpec {
        tool_spec(
            TOOL,
            "Append one fixed fictional line to the isolated fixture log.",
            json!({
                "type": "object",
                "properties": {"operation": {"type": "string", "enum": [OPERATION]}},
                "required": ["operation"],
                "additionalProperties": false,
            }),
        )
    }

    fn parallel_safe(&self) -> bool {
        self.case == Case::ParallelBatch
    }

    fn execute<'a>(&'a self, args: Value, cx: &'a ToolContext) -> ToolFuture<'a> {
        Box::pin(async move {
            assert_eq!(args, arguments());
            let first = self.attempts.fetch_add(1, Ordering::SeqCst) == 0;
            if first && self.case == Case::Rejected {
                return ToolOutcome::error(REJECTED);
            }
            let path = cx.workspace.root().join(LOG);
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            file.write_all(LINE.as_bytes()).unwrap();
            file.sync_all().unwrap();
            drop(file);
            if !first {
                return ToolOutcome::ok(ACK);
            }
            if self.case == Case::Timeout {
                // The core deadline, not a fixture-generated error, ends the call.
                return std::future::pending().await;
            }
            ToolOutcome::unknown_effect(LOST)
        })
    }
}

fn arguments() -> Value {
    json!({"operation": OPERATION})
}

async fn request(socket: &mut TcpStream) -> Value {
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("POST /v1/chat/completions "));
    let mut length = None;
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            assert!(!name.eq_ignore_ascii_case("authorization"));
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
    }
    let length = length.unwrap();
    assert!(length < 64 * 1024);
    let mut data = vec![0; length];
    reader.read_exact(&mut data).await.unwrap();
    serde_json::from_slice(&data).unwrap()
}

async fn respond(socket: &mut TcpStream, delta: Value, stop: &str) {
    let delta = json!({"choices": [{"index": 0, "delta": delta, "finish_reason": null}]});
    let stop = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": stop}]});
    let body = format!("data: {delta}\n\ndata: {stop}\n\ndata: [DONE]\n\n");
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    socket.write_all(headers.as_bytes()).await.unwrap();
    socket.write_all(body.as_bytes()).await.unwrap();
}

fn call(id: &str, case: Case) -> Value {
    let (name, args) = if case == Case::Script {
        // Deliberately discard the child result. The parent must still warn.
        let code = format!("tool('{TOOL}', {}); return 'script finished';", arguments());
        ("script", json!({"code":code, "label":"Run fixture"}))
    } else {
        (TOOL, arguments())
    };
    json!({"tool_calls": [{
        "index": 0, "id": id, "type": "function",
        "function": {"name": name, "arguments": args.to_string()}
    }]})
}

fn wire_result<'a>(request: &'a Value, call_id: &str) -> &'a str {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == call_id)
        .expect("model request must carry the matching tool result")["content"]
        .as_str()
        .unwrap()
}

async fn provide(listener: TcpListener, ledger: PathBuf, case: Case) {
    let (mut first, _) = listener.accept().await.unwrap();
    let initial = request(&mut first).await;
    let name = if case == Case::Script { "script" } else { TOOL };
    assert!(
        initial["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == name)
    );
    assert!(!ledger.exists());
    let mut initial = call(FIRST, case);
    if case == Case::ParallelBatch {
        let mut second = call(SECOND, case)["tool_calls"][0].clone();
        second["index"] = json!(1);
        initial["tool_calls"].as_array_mut().unwrap().push(second);
    }
    respond(&mut first, initial, "tool_calls").await;
    drop(first);

    if case != Case::ParallelBatch {
        let (mut replay, _) = listener.accept().await.unwrap();
        let next = request(&mut replay).await;
        if case == Case::Rejected {
            assert!(!ledger.exists(), "rejection must precede the mutation");
            assert_eq!(wire_result(&next, FIRST), format!("ERROR: {REJECTED}"));
        } else {
            assert_eq!(fs::read_to_string(&ledger).unwrap(), LINE);
            assert!(wire_result(&next, FIRST).starts_with("ERROR: Effect unknown."));
        }
        respond(&mut replay, call(SECOND, case), "tool_calls").await;
    }

    let (mut done, _) = listener.accept().await.unwrap();
    let last = request(&mut done).await;
    let first = wire_result(&last, FIRST);
    let second = wire_result(&last, SECOND);
    if case == Case::Rejected {
        assert_eq!(second, ACK);
    } else {
        assert!(first.starts_with("ERROR: Effect unknown."), "{first}");
        assert!(second.starts_with("ERROR: Effect unknown."), "{second}");
        if case == Case::Script {
            assert!(first.contains("script finished"));
            assert!(!first.contains(LOST), "don't disclose hidden child output");
        } else {
            assert!(first.contains(if case == Case::Timeout {
                "timed out"
            } else {
                LOST
            }));
            assert!(second.contains(BLOCKED));
        }
    }
    assert_eq!(fs::read_to_string(&ledger).unwrap(), LINE);
    respond(&mut done, json!({"content": "Fixture finished."}), "stop").await;
    drop(done);

    if case == Case::Unknown {
        let (mut fresh, _) = listener.accept().await.unwrap();
        let _ = request(&mut fresh).await;
        respond(&mut fresh, call(NEW_TURN, case), "tool_calls").await;
        drop(fresh);
        let (mut end, _) = listener.accept().await.unwrap();
        assert_eq!(wire_result(&request(&mut end).await, NEW_TURN), ACK);
        assert_eq!(fs::read_to_string(ledger).unwrap(), LINE.repeat(2));
        respond(&mut end, json!({"content":"New command finished."}), "stop").await;
    }
}

async fn exercise(case: Case) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let scratch = Scratch::new();
        let path = scratch.0.join(LOG);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let provider = tokio::spawn(provide(listener, path.clone(), case));
        let route = Route {
            provider: "loopback-fixture".into(),
            model: "synthetic".into(),
            endpoint,
            protocol: Arc::new(OpenAiChat::new(Compat::for_protocol(
                ProtocolId::OpenAiChat,
            ))),
            auth: Auth::None,
            framing: Framing::Sse,
            headers: Vec::new(),
            context_window: 16_000,
            max_output_tokens: 256,
        };
        let client = Client::with_resolver(Arc::new(NoCredentials)).unwrap();
        let mode = if case == Case::Script {
            ToolMode::CodeV1
        } else {
            ToolMode::Direct
        };
        let meta = SessionMeta::new("fixture", "loopback-fixture", "synthetic", "openai-chat")
            .tool_mode(mode);
        let log = Arc::new(SessionLog::create(&scratch.0, &meta).unwrap());
        let session = Session::new(route, client).with_sink(log.clone());
        let mut registry = ToolRegistry::new();
        let attempts = Arc::new(AtomicUsize::new(0));
        registry.register(FixtureAppend {
            attempts: attempts.clone(),
            case,
        });
        let (gate, mut asks) = PermissionGate::ask();
        let permissions = tokio::spawn(async move {
            let mut count = 0;
            while let Some(request) = asks.recv().await {
                assert_eq!(request.tool, TOOL);
                count += 1;
                request.respond(PermissionDecision::Allow);
            }
            count
        });
        let mut harness = Harness::new(
            session,
            Arc::new(registry),
            Workspace::open(&scratch.0).unwrap(),
        )
        .with_permissions(gate)
        .with_tool_mode(mode)
        .with_script_output_events()
        .with_max_turns(4);
        if case == Case::Timeout {
            harness = harness.with_limits(keel_core::short_limits(Duration::from_millis(75)));
        }
        let mut finished = Vec::new();
        let mut automatic_retries = 0;
        let outcome = harness
            .run("Run the fictional append fixture.", |event| match event {
                RunEvent::ToolFinished {
                    call_id,
                    name: TOOL,
                    is_error,
                    output,
                    ..
                } => {
                    finished.push((call_id.to_owned(), output.to_owned(), is_error));
                }
                RunEvent::Retrying { .. } => automatic_retries += 1,
                _ => {}
            })
            .await
            .unwrap();
        assert_eq!(outcome.stop, RunStop::EndTurn);
        assert_eq!(
            outcome.turns,
            if case == Case::ParallelBatch { 2 } else { 3 }
        );
        assert_eq!(outcome.text(), "Fixture finished.");
        assert_eq!(automatic_retries, 0);
        let mut expected = if case == Case::Rejected { 2 } else { 1 };
        assert_eq!(attempts.load(Ordering::SeqCst), expected);
        assert_eq!(fs::read_to_string(&path).unwrap(), LINE);
        assert_eq!(finished.len(), 2);
        assert!(finished[0].2);
        assert_eq!(finished[1].2, case != Case::Rejected);
        if case != Case::Rejected {
            assert!(finished[1].1.contains(BLOCKED));
        }
        if case == Case::Unknown {
            // A later explicit command is not a provider retry. Reuse the
            // same harness to prove both that state resets and approval recurs.
            let result = harness
                .run("Append the same row intentionally.", |_| {})
                .await
                .unwrap();
            assert_eq!(result.stop, RunStop::EndTurn);
            expected += 1;
            assert_eq!(attempts.load(Ordering::SeqCst), expected);
        }
        provider.await.unwrap();
        drop(harness);
        drop(log);
        assert_eq!(permissions.await.unwrap(), expected);

        let (_, _, messages, _) = SessionLog::open_with_state(&scratch.0, "fixture").unwrap();
        let journal: Vec<_> = messages
            .iter()
            .flat_map(|m| m.tool_results())
            .map(|(id, text, error)| (id.as_str().to_owned(), text.to_owned(), error))
            .collect();
        assert_eq!(journal.len(), if case == Case::Unknown { 3 } else { 2 });
        assert_eq!(journal[0].0, FIRST);
        assert_eq!(journal[1].0, SECOND);
        if case == Case::Script {
            assert!(
                journal
                    .iter()
                    .all(|(_, text, error)| *error && text.starts_with("Effect unknown."))
            );
        } else {
            assert_eq!(&journal[..2], finished.as_slice());
        }
    })
    .await
    .expect("bounded loopback tool result fixture");
}

#[tokio::test]
async fn ambiguous_reply_blocks_fresh_id_but_not_a_new_user_command() {
    exercise(Case::Unknown).await;
}

#[tokio::test]
async fn precommit_rejection_allows_an_approved_retry() {
    exercise(Case::Rejected).await;
}

#[tokio::test]
async fn core_timeout_after_sync_does_not_repeat_the_write() {
    exercise(Case::Timeout).await;
}

#[tokio::test]
async fn identical_batch_mutations_observe_prior_uncertainty() {
    exercise(Case::ParallelBatch).await;
}

#[tokio::test]
async fn script_cannot_hide_or_repeat_an_uncertain_child() {
    exercise(Case::Script).await;
}
