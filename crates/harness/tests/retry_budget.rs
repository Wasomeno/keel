//! Exercise the actual request/turn boundary against a credential-free local
//! provider. Counts and ordering are gates. Milliseconds are samples only;
//! the 15-second outer deadline is a hang guard, not a performance target.

use std::{
    fs,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use keel_core::{BudgetConfig, Harness, RunEvent, RunStop, Session, StallSignal};
use keel_llm_protocol::openai_chat::OpenAiChat;
use keel_llm_route::{Auth, Client, CredentialRef, Framing, RetryPolicy, Route, SecretResolver};
use keel_llm_types::{Compat, ErrorKind, LlmEvent, ProtocolId, ToolSpec};
use keel_tools::{
    PermissionGate, Tool, ToolContext, ToolFuture, ToolOutcome, ToolRegistry, Workspace, tool_spec,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

const INPUT: &str = "Read the synthetic fixture.";
const TOOL: &str = "fixture_read";
const RECEIPT: &str = "fixture value";
const BACKOFF: Duration = Duration::from_millis(20);

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

struct NoCredentials;
impl SecretResolver for NoCredentials {
    fn resolve(&self, _: &CredentialRef) -> Option<String> {
        panic!("fixture must not request credentials")
    }
}

#[derive(Default)]
struct SlowRead {
    announced: AtomicUsize,
    executed: AtomicUsize,
    completed: AtomicUsize,
}

impl Tool for SlowRead {
    fn name(&self) -> &str {
        TOOL
    }
    fn spec(&self) -> ToolSpec {
        tool_spec(
            TOOL,
            "Read the synthetic fixture.",
            json!({"type":"object","properties":{}}),
        )
    }
    fn read_only(&self) -> bool {
        true
    }
    fn execute<'a>(&'a self, args: Value, _: &'a ToolContext) -> ToolFuture<'a> {
        Box::pin(async move {
            assert_eq!(args, json!({}));
            let n = self.executed.fetch_add(1, SeqCst) + 1;
            assert_eq!(
                self.announced.load(SeqCst),
                n,
                "no feedback before execution"
            );
            tokio::time::sleep(Duration::from_millis(60)).await;
            self.completed.fetch_add(1, SeqCst);
            ToolOutcome::ok(RECEIPT)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Reply {
    Busy, // HTTP 503 before a stream opens
    Throttle,
    Unauthorized,
    Cut, // transient error after partial output
    CutRead,
    Read,
    Done,
}
use Reply::*;

async fn respond(socket: &mut TcpStream, reply: Reply, n: usize) -> Value {
    let mut reader = BufReader::new(&mut *socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("POST /v1/chat/completions "));
    let mut len = None;
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        if line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            assert!(!key.eq_ignore_ascii_case("authorization"));
            if key.eq_ignore_ascii_case("content-length") {
                len = Some(value.trim().parse::<usize>().unwrap());
            }
        }
    }
    let mut bytes = vec![0; len.filter(|n| *n < 64 * 1024).unwrap()];
    reader.read_exact(&mut bytes).await.unwrap();
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    let frame = |delta: Value, stop: Value| {
        let v = json!({"choices":[{"index":0,"delta":delta,"finish_reason":stop}]});
        format!("data: {v}\n\n")
    };
    let call = || {
        json!({"tool_calls":[{"index":0,"id":format!("read_{n}"),"type":"function",
        "function":{"name":TOOL,"arguments":"{}"}}]})
    };
    let failure = "data: {\"error\":{\"message\":\"temporary\"}}\n\n";
    let (status, mime, body) = match reply {
        Busy => (
            "503 Service Unavailable",
            "application/json",
            json!({"error":{"message":"temporary"}}).to_string(),
        ),
        Throttle => (
            "429 Too Many Requests",
            "application/json",
            json!({"error":{"message":"synthetic throttle"}}).to_string(),
        ),
        Unauthorized => (
            "401 Unauthorized",
            "application/json",
            json!({"error":{"message":"unauthorized fixture"}}).to_string(),
        ),
        Cut => (
            "200 OK",
            "text/event-stream",
            frame(json!({"content":"partial"}), Value::Null) + failure,
        ),
        CutRead => (
            "200 OK",
            "text/event-stream",
            // Fully formed-looking tool arguments, but the reply failed
            // before completion and must never cross the effect boundary.
            frame(call(), Value::Null) + failure,
        ),
        Read | Done => {
            let (delta, stop) = if reply == Read {
                (call(), "tool_calls")
            } else {
                (json!({"content":"complete"}), "stop")
            };
            (
                "200 OK",
                "text/event-stream",
                frame(delta, Value::Null) + &frame(json!({}), json!(stop)) + "data: [DONE]\n\n",
            )
        }
    };
    let extra_headers = if reply == Throttle {
        "Retry-After: 1\r\n"
    } else {
        ""
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\n{extra_headers}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
    request
}

#[derive(Clone, Copy, PartialEq)]
enum Profile {
    Short,
    CoreDefaults,
    CancelOnRetry,
}

// (HTTP responses already given, failed attempt for this model step, backoff in
// milliseconds, canonical error prefix). Test cases state these independently
// of the core policy to catch off-by-one counters and repeated notifications.
type ExpectedRetry = (usize, u32, u64, &'static str);

async fn evaluate(plan: &[Reply], stop: Option<RunStop>, expected: &[ExpectedRetry]) {
    evaluate_with(plan, stop, expected, Profile::Short).await;
}

async fn evaluate_with(
    plan: &[Reply],
    stop: Option<RunStop>,
    expected: &[ExpectedRetry],
    profile: Profile,
) {
    tokio::time::timeout(
        Duration::from_secs(15),
        run_plan(plan, stop, expected, profile),
    )
    .await
    .expect("bounded retry fixture");
}

// None means a terminal pre-stream provider error, not a failed model turn.
async fn run_plan(
    plan: &[Reply],
    stop: Option<RunStop>,
    expected: &[ExpectedRetry],
    profile: Profile,
) {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("keel-retry-{}", uuid::Uuid::new_v4())));
    fs::create_dir(&scratch.0).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let route = Route {
        provider: "loopback".into(),
        model: "synthetic".into(),
        endpoint: format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        ),
        protocol: Arc::new(OpenAiChat::new(Compat::for_protocol(
            ProtocolId::OpenAiChat,
        ))),
        auth: Auth::None,
        framing: Framing::Sse,
        headers: vec![],
        context_window: 16_000,
        max_output_tokens: 256,
    };
    let delay = if profile == Profile::CancelOnRetry {
        Duration::from_secs(30)
    } else {
        BACKOFF
    };
    let retry = RetryPolicy {
        max_attempts: 2,
        base_delay: delay,
        max_delay: delay,
    };
    let client = Client::with_resolver(Arc::new(NoCredentials)).unwrap();
    let mut session = Session::new(route, client);
    if profile == Profile::Short {
        session = session.with_retry(retry.clone());
    }
    let mut tools = ToolRegistry::new();
    let read = Arc::new(SlowRead::default());
    tools.register_arc(read.clone());
    let mut harness = Harness::new(
        session,
        Arc::new(tools),
        Workspace::open(&scratch.0).unwrap(),
    )
    .with_permissions(PermissionGate::AllowAll);
    if profile != Profile::CoreDefaults {
        harness = harness
            .with_retry(retry)
            .with_max_turns(6)
            .with_budget(BudgetConfig {
                repeated_calls: 3,
                ..Default::default()
            });
    }

    let cancel = harness.cancellation_token();
    let served = AtomicUsize::new(0);
    let mut wire = Vec::new();
    let mut finishes = 0;
    let mut replays = vec![];
    let mut feedback = None;
    let mut first_text = None;
    let clock = Instant::now();
    let outcome = {
        // Keep accepting through terminal state. An extra attempt fails at
        // the listener rather than looking like a connection error.
        let serve = async {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let n = wire.len();
                let reply = *plan
                    .get(n)
                    .expect("unexpected provider attempt beyond budget");
                wire.push(respond(&mut socket, reply, n).await);
                served.fetch_add(1, SeqCst);
            }
        };
        let run = harness.run(INPUT, |event| match event {
            RunEvent::ToolStarted { name, .. } => {
                assert_eq!(name, TOOL);
                read.announced.fetch_add(1, SeqCst);
                feedback.get_or_insert(clock.elapsed());
            }
            RunEvent::ToolFinished {
                name,
                output,
                is_error,
                ..
            } => {
                finishes += 1;
                assert_eq!(read.completed.load(SeqCst), finishes);
                assert_eq!((name, output, is_error), (TOOL, RECEIPT, false));
            }
            RunEvent::Retrying {
                attempt,
                after,
                error,
            } => {
                let (kind, cause) = error.split_once(": ").unwrap();
                let issued = served.load(SeqCst);
                let cause_name = if plan[issued - 1] == Throttle {
                    "synthetic throttle"
                } else {
                    "temporary"
                };
                assert!(
                    cause.contains(cause_name),
                    "unexpected retry cause: {error}"
                );
                replays.push((issued, attempt, after.as_millis() as u64, kind.to_owned()));
                feedback.get_or_insert(clock.elapsed());
                if profile == Profile::CancelOnRetry {
                    cancel.cancel();
                }
            }
            RunEvent::Model(LlmEvent::TextDelta { delta, .. }) if !delta.is_empty() => {
                first_text.get_or_insert(clock.elapsed());
                feedback.get_or_insert(clock.elapsed());
            }
            _ => {}
        });
        tokio::select! { result = run => result, _ = serve => unreachable!() }
    };

    let mut results = vec![];
    assert_eq!(wire.len(), plan.len());
    for (n, request) in wire.iter().enumerate() {
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "user")
                .map(|m| m["content"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [INPUT]
        );
        assert!(messages.iter().all(|m| m["content"] != "partial"));
        let receipts = messages
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| {
                (
                    m["tool_call_id"].as_str().unwrap().to_owned(),
                    m["content"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(receipts, results, "tool receipts at attempt {n}");
        if plan[n] == Read {
            results.push((format!("read_{n}"), RECEIPT));
        }
    }
    let calls = results.len();
    assert_eq!(read.announced.load(SeqCst), calls);
    assert_eq!(read.executed.load(SeqCst), calls);
    assert_eq!(finishes, calls);
    assert_eq!(
        replays,
        expected
            .iter()
            .map(|&(wire, attempt, delay, kind)| (wire, attempt, delay, kind.to_owned()))
            .collect::<Vec<_>>()
    );
    if let Some(stop) = stop {
        let outcome = outcome.unwrap();
        assert_eq!(outcome.stop, stop);
        let had_stream_at_stop = !matches!(plan.last().unwrap(), Busy | Throttle | Unauthorized);
        assert_eq!(
            outcome.turns,
            calls
                + usize::from(
                    matches!(stop, RunStop::EndTurn | RunStop::Failed)
                        || (stop == RunStop::Cancelled && had_stream_at_stop)
                )
        );
        if stop == RunStop::EndTurn {
            assert_eq!(outcome.text(), "complete");
        } else if stop == RunStop::Stalled(StallSignal::RepeatedCall) {
            assert_eq!(outcome.progress.repeated_call_streak, 3);
            assert_eq!(outcome.progress.distinct_results, 1);
        }
    } else {
        let error = outcome.unwrap_err();
        let expected = if plan.last() == Some(&Unauthorized) {
            (ErrorKind::Auth, Some(401))
        } else {
            (ErrorKind::ServerError, Some(503))
        };
        assert_eq!((error.kind, error.status), expected);
    }
    eprintln!(
        "sequence={plan:?} attempts={} replay_events={} tools={calls} \
             first_feedback={feedback:?} first_text={first_text:?} total={:?}",
        wire.len(),
        replays.len(),
        clock.elapsed()
    );
}

#[tokio::test]
async fn clean_slow_tool_reports_progress_before_execution() {
    evaluate(&[Read, Done], Some(RunStop::EndTurn), &[]).await;
}

#[tokio::test]
async fn transient_pre_stream_retry_does_not_repeat_slow_tool() {
    evaluate(
        &[Busy, Read, Done],
        Some(RunStop::EndTurn),
        &[(1, 1, 20, "server_error")],
    )
    .await;
}

#[tokio::test]
async fn mid_stream_retry_preserves_tool_receipt_and_surfaces_backoff() {
    evaluate(
        &[Read, Cut, Done],
        Some(RunStop::EndTurn),
        &[(2, 1, 20, "server_error")],
    )
    .await;
}

#[tokio::test]
async fn exhausted_pre_stream_attempts_do_not_loop() {
    evaluate(&[Busy, Busy], None, &[(1, 1, 20, "server_error")]).await;
}

#[tokio::test]
async fn exhausted_mid_stream_attempts_do_not_loop() {
    evaluate(
        &[Read, Cut, Cut],
        Some(RunStop::Failed),
        &[(2, 1, 20, "server_error")],
    )
    .await;
}

#[tokio::test]
async fn pre_stream_failure_and_partial_reply_share_the_default_budget() {
    evaluate_with(
        &[Busy, Cut, Cut],
        Some(RunStop::Failed),
        &[(1, 1, 250, "server_error"), (2, 2, 500, "server_error")],
        Profile::CoreDefaults,
    )
    .await;
}

#[tokio::test]
async fn partial_reply_and_pre_stream_failure_share_the_default_budget() {
    evaluate_with(
        &[Cut, Cut, Busy],
        None,
        &[(1, 1, 250, "server_error"), (2, 2, 500, "server_error")],
        Profile::CoreDefaults,
    )
    .await;
}

#[tokio::test]
async fn a_legitimate_next_step_after_a_tool_gets_a_fresh_budget() {
    evaluate_with(
        &[Busy, CutRead, Read, Cut, Busy, Done],
        Some(RunStop::EndTurn),
        &[
            (1, 1, 250, "server_error"),
            (2, 2, 500, "server_error"),
            (4, 1, 250, "server_error"),
            (5, 2, 500, "server_error"),
        ],
        Profile::CoreDefaults,
    )
    .await;
}

#[tokio::test]
async fn retry_after_hint_and_cause_are_reported() {
    evaluate_with(
        &[Throttle, Done],
        Some(RunStop::EndTurn),
        &[(1, 1, 1_000, "rate_limit")],
        Profile::CoreDefaults,
    )
    .await;
}

#[tokio::test]
async fn a_nonretryable_provider_failure_does_not_announce_a_retry() {
    evaluate(&[Unauthorized], None, &[]).await;
}

#[tokio::test]
async fn cancellation_after_pre_stream_retry_notice_stops_before_next_request() {
    evaluate_with(
        &[Busy],
        Some(RunStop::Cancelled),
        &[(1, 1, 30_000, "server_error")],
        Profile::CancelOnRetry,
    )
    .await;
}

#[tokio::test]
async fn cancellation_after_mid_stream_retry_notice_stops_before_next_request() {
    evaluate_with(
        &[Cut],
        Some(RunStop::Cancelled),
        &[(1, 1, 30_000, "server_error")],
        Profile::CancelOnRetry,
    )
    .await;
}

#[tokio::test]
async fn repeated_tool_stall_stops_before_another_request() {
    evaluate(
        &[Read, Read, Read],
        Some(RunStop::Stalled(StallSignal::RepeatedCall)),
        &[],
    )
    .await;
}
