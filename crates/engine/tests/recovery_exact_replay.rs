//! Offline recovery at the normal queue_command RPC boundary.
//!
//! A deterministic harness substitutes for the provider and tool. No accounts,
//! app process, or external network are involved. The fixture deliberately
//! appends (not overwrites) so a second execution cannot be hidden by equal bytes.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::Stream;
use keel_engine::{Engine, EngineConfig, ManualClock};
use keel_harness::{
    Harness, HarnessError, Model, ModelId, ReasoningLevel, RunControls, SessionSpec,
};
use keel_proto::{AgentEvent, HarnessId, TurnStatus};
use keel_rpc::{BootConfig, Identity, Mode, Outcome, ServerGuard, boot};
use keel_store::{DocsStore, Layout};
use serde_json::{Value, json};
use uuid::Uuid;

const FILE: &str = "recovery-fixture.log";
const LINE: &str = "synthetic append\n";
const REQUEST: &str = "Append the synthetic receipt once.";
const LOST_RESULT: &str = "synthetic tool reply lost after commit";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        // Use a short name to fit macOS's Unix-socket path limit.
        let name = Uuid::new_v4().simple().to_string();
        let path = std::env::temp_dir().join(format!("kr-{}", &name[..12]));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct AppendHarness {
    workspace: PathBuf,
    lose_result: bool,
}

#[async_trait::async_trait]
impl Harness for AppendHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }

    fn display_name(&self) -> &str {
        "Recovery fixture"
    }

    fn installed(&self) -> bool {
        true
    }

    fn executable(&self) -> Option<PathBuf> {
        None
    }

    fn version(&self) -> &str {
        "0"
    }

    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(Vec::new())
    }

    async fn reasoning_levels(&self, _: &ModelId) -> Result<Vec<ReasoningLevel>, HarnessError> {
        Ok(Vec::new())
    }

    async fn run(
        &self,
        spec: SessionSpec,
        _: RunControls,
    ) -> Result<Pin<Box<dyn Stream<Item = Result<AgentEvent, HarnessError>> + Send>>, HarnessError>
    {
        if spec.cwd != self.workspace || spec.initial_text != REQUEST {
            return Err(HarnessError::Failed("unexpected fixture input".into()));
        }
        let receipt = spec.cwd.join(FILE);
        let lose_result = self.lose_result;
        Ok(Box::pin(futures::stream::unfold(
            (0, receipt),
            move |(step, receipt)| async move {
                let event = match step {
                    0 => Ok(AgentEvent::ToolStarted {
                        tool_id: "fixture-append".into(),
                        name: "fixture_append".into(),
                        input_bytes: LINE.len() as u64,
                        detail: FILE.into(),
                        label: String::new(),
                        subagent: None,
                        kind: Some("edit".into()),
                    }),
                    1 => (|| {
                        let mut file = OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&receipt)?;
                        file.write_all(LINE.as_bytes())?;
                        file.sync_all()?;
                        Ok::<_, std::io::Error>(())
                    })()
                    .map_err(|error| HarnessError::Failed(error.to_string()))
                    .and_then(|()| {
                        if lose_result {
                            // The mutation has been synced; no successful tool reply follows.
                            return Err(HarnessError::Failed(LOST_RESULT.into()));
                        }
                        Ok(AgentEvent::ToolFinished {
                            tool_id: "fixture-append".into(),
                            summary: "appended".into(),
                            output_bytes: 8,
                            is_error: false,
                            images: vec![],
                            output_tail: "appended".into(),
                            subagent: None,
                            diff: None,
                            duration_ms: None,
                        })
                    }),
                    2 if !lose_result => Ok(AgentEvent::Done {
                        status: TurnStatus::Completed {},
                    }),
                    _ => return None,
                };
                Some((event, (step + 1, receipt)))
            },
        )))
    }
}

fn start(data: &Path, work: &Path, lose_result: bool) -> (ServerGuard, Engine) {
    let layout = Layout::open(data).unwrap();
    let identity = Identity {
        device_id: layout.device_id().to_string(),
        scope: "local".into(),
    };
    let server = boot(
        &BootConfig {
            data_dir: data.to_owned(),
            port: 0, // Any free loopback port; this fixture uses only the app duplex.
            mode: Mode::Headless,
            hello_budget: Duration::from_millis(10),
            retry_for: Duration::ZERO,
        },
        || Ok(identity.clone()),
    )
    .unwrap();
    let Outcome::Engine(server) = server else {
        panic!("expected isolated RPC server")
    };
    let engine = {
        let handle = server.handle();
        let _entered = handle.enter();
        Engine::open(EngineConfig {
            store: DocsStore::open(layout.profile_dir()).unwrap(),
            device_id: identity.device_id,
            scope: identity.scope,
            clock: Arc::new(ManualClock::new(5_000)),
            harnesses: vec![Arc::new(AppendHarness {
                workspace: work.to_owned(),
                lose_result,
            })],
            compaction_bytes: 8 * 1024 * 1024,
        })
    };
    server.install_host(Arc::new(engine.clone()));
    assert_eq!(
        exchange(&server, "hello", "hello", json!({"token": "", "proto": 1}))["result"]["scope"],
        "local"
    );
    (server, engine)
}

fn envelope(id: &str, method: &str, params: &Value) -> String {
    json!({"id": id, "method": method, "params": params}).to_string()
}

fn exchange(server: &ServerGuard, id: &str, method: &str, params: Value) -> Value {
    server.duplex_write(&envelope(id, method, &params)).unwrap();
    let frame = server.duplex_read_timeout(Duration::from_secs(5)).unwrap();
    let reply: Value = serde_json::from_slice(&frame[4..]).unwrap();
    assert_eq!(reply["id"], id);
    reply
}

fn queue(chat: &str, command_id: Uuid, message_id: &str) -> Value {
    json!({"chat_id": chat, "command": {
        "type": "send", "command_id": command_id, "message_id": message_id,
        "text": REQUEST, "shown": true,
    }})
}

fn wait_for_settlement(engine: &Engine, chat: &str, marker: &Path, lines: usize, status: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let expected = LINE.repeat(lines);
    while Instant::now() < deadline {
        if engine.live_runs() == 0
            && engine
                .store_registry_arc()
                .view()
                .chats
                .iter()
                .any(|r| r.id == chat && r.status == status)
            && fs::read_to_string(marker)
                .as_deref()
                .is_ok_and(|text| text == expected)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("fixture did not settle as {status} with {lines} durable append(s)");
}

fn assert_ledger(engine: &Engine, chat: &str, expected: &[(Uuid, &str)]) {
    let view = engine.ensure_session(chat).unwrap().view();
    assert_eq!(view.commands.len(), expected.len());
    assert_eq!(
        view.messages
            .iter()
            .filter(|row| row.role == "user")
            .count(),
        expected.len()
    );
    for (id, message_id) in expected {
        let command = view
            .commands
            .iter()
            .find(|entry| entry.command_id == *id)
            .unwrap();
        assert_eq!(command.outcome.as_deref(), Some("processed"));
        assert!(
            view.messages
                .iter()
                .any(|row| row.id == *message_id && row.role == "user" && row.text == REQUEST)
        );
    }
}

fn assert_first_journal(data: &Path, chat: &str, command: Uuid, lose_result: bool) {
    let dir = data.join("profiles/local/journals").join(chat);
    let files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "exact replay must not launch a second run");
    let raw = fs::read_to_string(&files[0]).unwrap();
    let entries: Vec<Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(entries[0]["command_id"], command.to_string());
    let count = |kind: &str| {
        entries
            .iter()
            .filter(|e| e["event"]["type"] == kind)
            .count()
    };
    assert_eq!(count("tool_started"), 1);
    assert_eq!(count("tool_finished"), usize::from(!lose_result));
    assert_eq!(count("done"), 1);
    let terminal = entries
        .iter()
        .find(|e| e["event"]["type"] == "done")
        .unwrap();
    assert_eq!(
        terminal["event"]["status"]["type"],
        if lose_result { "aborted" } else { "completed" }
    );
}

fn scenario(lose_result: bool) {
    let tmp = Scratch::new();
    let data = tmp.0.join("data");
    let work = tmp.0.join("work");
    fs::create_dir(&work).unwrap();
    let work = work.canonicalize().unwrap();
    let marker = work.join(FILE);
    let (server, engine) = start(&data, &work, lose_result);
    let row = exchange(
        &server,
        "create",
        "create_chat",
        json!({
            "cwd": work, "harness": "mock", "model": "mock",
        }),
    );
    let chat = row["result"]["chat_id"].as_str().expect("fixture chat");
    let first = Uuid::from_u128(1);
    let saved_request = queue(chat, first, "original-message");
    server
        .duplex_write(&envelope("unread-ack", "queue_command", &saved_request))
        .unwrap();
    let status = if lose_result { "aborted" } else { "idle" };
    wait_for_settlement(&engine, chat, &marker, 1, status);
    // Drop the client without ever reading the command reply. The independent
    // journal, ledger, and synced file show the command was already handled.
    drop(server.take_duplex().unwrap());
    assert_ledger(&engine, chat, &[(first, "original-message")]);
    assert_first_journal(&data, chat, first, lose_result);
    engine.shutdown();
    drop(engine);
    drop(server);

    let (server, engine) = start(&data, &work, lose_result);
    assert_ledger(&engine, chat, &[(first, "original-message")]);
    let replay = exchange(&server, "replay", "queue_command", saved_request);
    // This is a rejection of the delivery retry, not a report that the
    // original edit failed or a replay of the original success receipt.
    assert_eq!(
        replay["error"],
        json!({"code": "bad_params", "message": "duplicate command"})
    );
    assert!(replay.get("result").is_none());
    assert_eq!(engine.live_runs(), 0);
    assert_eq!(fs::read_to_string(&marker).unwrap(), LINE);
    assert_ledger(&engine, chat, &[(first, "original-message")]);
    assert_first_journal(&data, chat, first, lose_result);

    // The same intention sent as a fresh composer submission is not deduped.
    let fresh = Uuid::from_u128(2);
    let reply = exchange(
        &server,
        "fresh",
        "queue_command",
        queue(chat, fresh, "fresh-message"),
    );
    assert_eq!(reply["result"]["status"], "processed");
    wait_for_settlement(&engine, chat, &marker, 2, status);
    assert_ledger(
        &engine,
        chat,
        &[(first, "original-message"), (fresh, "fresh-message")],
    );
    engine.shutdown();
}

#[test]
fn lost_queue_ack_exact_replay_does_not_repeat_durable_work() {
    scenario(false);
}

#[test]
fn modeled_lost_tool_reply_is_not_success_or_automatic_repeat() {
    scenario(true);
}
