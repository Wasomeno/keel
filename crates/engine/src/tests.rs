//! Supervisor, journal, recovery, watchdog, and duplex checks.
//! Temps stay off the user data directory. Nothing here spawns a CLI.

use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use crate::repo;
use keel_doc::{ChatRow, NewSession, Outcome, PartView, SpaceRow, ToolRow};
use keel_harness::{ControlMsg, MockHarness, Step};
use keel_proto::{
    AgentEvent, HarnessId, PermissionMode, QuestionKind, RpcRequest, SubagentRef, TurnStatus,
    UserCommand, UserInputAnswer, UserInputQuestion,
};
use keel_rpc::{
    BootConfig, EngineHost, Identity, LockResult, Mode, Outbound, Outcome as BootOutcome, boot,
    try_lock,
};
use keel_store::{DocsStore, Layout, session_doc_id};
use serde_json::{Value, json};
use uuid::Uuid;

use super::journal::{Journal, replay};
use super::{
    COMPACTION_BYTES, Clock, Engine, EngineConfig, EngineError, INTERRUPT_DEADLINE_MS,
    MAX_LIVE_RUNS, ManualClock, QueueStatus, RETAIN_DAYS, RETAIN_MS, SNAPSHOT_FLUSH_MS,
    STALL_WATCHDOG_MS, STREAM_COMMIT_MS, WARM_CAP, WARM_DAYS, WARM_MS,
};

const DEVICE: &str = "22222222-2222-2222-2222-222222222222";
const STATUS_IDLE: &str =
    r#"{"id":"c2","result":{"scope":"local","lock":true,"live_runs":0,"last_watchdog":null}}"#;

struct Tmp {
    path: PathBuf,
}

impl Tmp {
    fn new(label: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("keel-engine-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn open_engine(
    tmp: &Tmp,
    clock: &Arc<ManualClock>,
    harness: &Arc<MockHarness>,
    compaction: usize,
) -> Engine {
    let store = DocsStore::open(tmp.path().join("profile")).expect("store");
    Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock: clock.clone(),
        harnesses: vec![harness.clone()],
        compaction_bytes: compaction,
    })
}

fn chat(engine: &Engine) -> String {
    fs::create_dir_all("/tmp/keel-work").expect("work dir");
    engine
        .create_chat("/tmp/keel-work", "mock", "mock")
        .expect("chat")
}

#[test]
fn engine_start_materializes_the_document_skills() {
    let tmp = Tmp::new("builtin-skills");
    let clock = Arc::new(ManualClock::new(1_000));
    let harness = Arc::new(MockHarness::silent());
    let _engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);

    let root = keel_harness::document_skills_root(&tmp.path().join("profile"));
    for skill in keel_harness::DOCUMENT_SKILLS {
        assert!(
            root.join(skill.name).join("SKILL.md").is_file(),
            "{} was not written at engine start",
            skill.name
        );
    }
}

#[tokio::test]
async fn sidechat_persists_source_and_snapshot_without_resuming_parent() {
    let tmp = Tmp::new("sidechat");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let parent = chat(&engine);
    let parent_doc = engine.ensure_session(&parent).unwrap();
    parent_doc.append_message("u", "user", 1).unwrap();
    parent_doc
        .append_text("u", "text", "first question")
        .unwrap();
    parent_doc.append_message("a", "assistant", 2).unwrap();
    parent_doc.append_text("a", "text", "first answer").unwrap();
    parent_doc.append_message("later", "user", 3).unwrap();
    parent_doc
        .append_text("later", "text", "not inherited")
        .unwrap();
    engine.store_native(&parent, "parent-native", None);
    engine.set_chat_permission(&parent, "auto_edit").unwrap();

    let (outbound, _rx) = Outbound::pair();
    let call = |engine: &Engine, method: &str, params: Value| {
        serde_json::from_str::<Value>(
            &engine
                .handle(
                    &RpcRequest {
                        id: "test".into(),
                        method: method.into(),
                        params,
                    },
                    &outbound,
                )
                .unwrap(),
        )
        .unwrap()
    };
    let create = |engine: &Engine, parent: &str, source: &str| {
        call(
            engine,
            "create_sidechat",
            json!({"parent_chat_id": parent, "message_id": source}),
        )
    };
    let open = |engine: &Engine, parent: &str| {
        call(engine, "create_sidechat", json!({"parent_chat_id": parent}))
    };
    let empty = chat(&engine);
    let empty_open = open(&engine, &empty);
    let empty_child = empty_open["result"]["chat_id"].as_str().unwrap();
    assert_eq!(empty_open["result"]["source"]["message_id"], "");
    assert!(
        engine
            .ensure_session(empty_child)
            .unwrap()
            .view()
            .meta
            .sidechat_context
            .is_empty()
    );
    assert_eq!(open(&engine, &empty)["result"], empty_open["result"]);

    let with_history = chat(&engine);
    let history_doc = engine.ensure_session(&with_history).unwrap();
    history_doc.append_message("first", "user", 1).unwrap();
    history_doc.append_text("first", "text", "earlier").unwrap();
    history_doc.append_message("last", "assistant", 2).unwrap();
    history_doc.append_text("last", "text", "latest").unwrap();
    let history_open = open(&engine, &with_history);
    let history_child = history_open["result"]["chat_id"].as_str().unwrap();
    assert_eq!(history_open["result"]["source"]["message_id"], "last");
    let history_child_doc = engine.ensure_session(history_child).unwrap();
    assert_eq!(
        history_child_doc.view().meta.sidechat_context,
        "User: earlier\nAssistant: latest\n"
    );
    assert!(history_child_doc.view().messages.is_empty());

    assert_eq!(
        create(&engine, &parent, "missing")["error"]["code"],
        "bad_params"
    );
    engine
        .queue_command(&parent, send("still running"))
        .unwrap();
    let child = create(&engine, &parent, "a")["result"]["chat_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        engine.live_runs(),
        1,
        "creating the child doesn't start a run"
    );
    assert_eq!(create(&engine, &child, "a")["error"]["code"], "bad_params");
    parent_doc.append_text("a", "text", " later edit").unwrap();
    let child_doc = engine.ensure_session(&child).unwrap();
    let child_view = child_doc.view();
    assert!(child_view.messages.is_empty());
    assert!(child_view.meta.native_session.is_empty());
    assert_eq!(child_view.meta.cwd, parent_doc.view().meta.cwd);
    let expected = "User: first question\nAssistant: first answer\n";
    assert_eq!(child_view.meta.sidechat_context, expected);
    {
        let rows = engine.lock().store.registry().view().chats;
        let row = rows.iter().find(|row| row.id == child).unwrap();
        assert_eq!(row.permission, "auto_edit");
        assert_eq!(row.sidechat_source.as_ref().unwrap().message_id, "a");
    }

    engine
        .queue_command(&child, send("child follow-up"))
        .unwrap();
    assert_eq!(engine.live_runs(), 2);
    assert!(
        engine
            .ensure_session(&parent)
            .unwrap()
            .view()
            .messages
            .iter()
            .all(|m| !m.text.contains("child follow-up"))
    );
    engine.shutdown();
    drop(engine);
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    assert_eq!(open(&engine, &parent)["result"]["chat_id"], child);
    assert_eq!(
        open(&engine, &with_history)["result"],
        history_open["result"]
    );
    assert_eq!(
        engine
            .ensure_session(&child)
            .unwrap()
            .view()
            .meta
            .sidechat_context,
        expected
    );
    assert!(
        call(&engine, "delete_chats", json!({"chat_ids": [parent]}))
            .get("result")
            .is_some()
    );
    assert!(
        !engine
            .lock()
            .store
            .registry()
            .view()
            .chats
            .iter()
            .any(|row| row.id == child)
    );
}

fn send(text: &str) -> UserCommand {
    UserCommand::Send {
        command_id: Uuid::new_v4(),
        message_id: format!("user-{}", Uuid::new_v4()),
        text: text.to_string(),
        attachments: Vec::new(),
        shown: true,
        target_bot: None,
        design_refs: Vec::new(),
    }
}

fn command_of(command: &UserCommand) -> Uuid {
    match command {
        UserCommand::Send { command_id, .. }
        | UserCommand::Steer { command_id, .. }
        | UserCommand::Interrupt { command_id }
        | UserCommand::StopSubagent { command_id, .. }
        | UserCommand::Answer { command_id, .. } => *command_id,
    }
}

async fn until(engine: &Engine, mut ready: impl FnMut() -> bool) {
    for _ in 0..40 {
        if ready() {
            return;
        }
        engine.drive().await;
    }
    assert!(ready(), "engine did not reach the expected state");
}

fn put_chat(
    store: &mut DocsStore,
    device: &str,
    chat_id: &str,
    host: &str,
    at: i64,
    archived: bool,
    status: &str,
) {
    if store.registry().view().spaces.is_empty() {
        store
            .registry()
            .put_space(&SpaceRow {
                id: "space".to_string(),
                device_id: device.to_string(),
                path: "/tmp/keel-work".to_string(),
                name: "work".to_string(),
                git_detected: false,
                checkout_id: String::new(),
                repository_id: String::new(),
            })
            .expect("space");
    }
    store
        .registry()
        .put_chat(&ChatRow {
            id: chat_id.to_string(),
            sidechat_source: None,
            automation_source: None,
            device_id: device.to_string(),
            title: chat_id.to_string(),
            archived,
            cwd: "/tmp/keel-work".to_string(),
            branch: String::new(),
            checkout_id: String::new(),
            space_id: "space".to_string(),
            last_seen_at: at,
            last_message_preview: String::new(),
            last_message_at: at,
            harness: "mock".to_string(),
            model: "mock".to_string(),
            reasoning: String::new(),
            permission: String::new(),
            plan_mode: false,
            status: status.to_string(),
            usage: Default::default(),
        })
        .expect("chat row");
    store
        .create_session(NewSession {
            chat_id: chat_id.to_string(),
            host_device: host.to_string(),
            space_id: "space".to_string(),
            harness: HarnessId::Mock,
            cwd: "/tmp/keel-work".to_string(),
            model: "mock".to_string(),
            reasoning: String::new(),
            native_session: String::new(),
            created_at: at,
        })
        .expect("session");
}

fn frame_json(raw: &[u8]) -> String {
    let len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    String::from_utf8(raw[4..4 + len].to_vec()).expect("utf8")
}

fn rpc(
    guard: &keel_rpc::ServerGuard,
    id: &str,
    method: &str,
    params: Value,
) -> (String, Vec<String>) {
    let body = json!({ "id": id, "method": method, "params": params }).to_string();
    guard.duplex_write(&body).expect("write");
    let mut extra = Vec::new();
    let reply = loop {
        let raw = guard
            .duplex_read_timeout(Duration::from_secs(2))
            .expect("read");
        let text = frame_json(&raw);
        if text.contains(&format!("\"id\":\"{id}\"")) {
            break text;
        }
        extra.push(text);
    };
    while let Ok(raw) = guard.duplex_read_timeout(Duration::from_millis(40)) {
        extra.push(frame_json(&raw));
    }
    (reply, extra)
}

struct Mem(Arc<Mutex<Vec<u8>>>);

impl Write for Mem {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_log(run: impl FnOnce()) -> String {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&buf);
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || Mem(Arc::clone(&writer)))
        .finish();
    tracing::subscriber::with_default(subscriber, run);
    String::from_utf8(buf.lock().expect("log").clone()).expect("log utf8")
}

#[test]
fn constants_match_the_spec() {
    assert_eq!(MAX_LIVE_RUNS, 8);
    assert_eq!(COMPACTION_BYTES, 8 * 1024 * 1024);
    assert_eq!(RETAIN_DAYS, 30);
    assert_eq!(RETAIN_MS, 30 * 24 * 60 * 60 * 1000);
    assert_eq!(WARM_DAYS, 14);
    assert_eq!(WARM_MS, 14 * 24 * 60 * 60 * 1000);
    assert_eq!(WARM_CAP, 30);
    assert_eq!(STALL_WATCHDOG_MS, 600_000);
    assert_eq!(INTERRUPT_DEADLINE_MS, 15_000);
    assert_eq!(STREAM_COMMIT_MS, 120);
    assert_eq!(SNAPSHOT_FLUSH_MS, 5_000);
}

#[test]
fn profile_directory_is_owner_only() {
    let tmp = Tmp::new("mode");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let mode = fs::metadata(engine.profile())
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
}

#[test]
fn journal_syncs_every_fifty_events_or_one_second() {
    let tmp = Tmp::new("journal");
    let path = tmp.path().join("run.jsonl");
    let mut journal = Journal::create(&path, "cmd-1", 10_000).expect("create");
    assert_eq!(journal.last_seq(), 1);
    assert_eq!(journal.pending(), 0);
    let event = AgentEvent::Text {
        message_id: "m".to_string(),
        part_id: "p".to_string(),
        delta: "x".to_string(),
        subagent: None,
    };
    for _ in 0..49 {
        journal.append_event(10_000, &event).expect("append");
    }
    assert_eq!(journal.pending(), 49);
    journal.append_event(10_000, &event).expect("fiftieth");
    assert_eq!(journal.pending(), 0);
    journal.append_event(10_000, &event).expect("one more");
    assert_eq!(journal.pending(), 1);
    assert_eq!(journal.last_seq(), 52);
    journal.poll_sync(10_999).expect("early");
    assert_eq!(journal.pending(), 1);
    journal.poll_sync(11_000).expect("second");
    assert_eq!(journal.pending(), 0);
    drop(journal);
    let info = replay(&path).expect("replay");
    assert_eq!(info.last_seq, 52);
    assert!(!info.terminal);
    assert_eq!(info.command_id.as_deref(), Some("cmd-1"));
}

#[tokio::test]
async fn fifth_live_run_is_busy_and_is_not_appended() {
    let tmp = Tmp::new("busy");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let mut ids = Vec::new();
    let mut first_command = None;
    for index in 0..MAX_LIVE_RUNS {
        let id = chat(&engine);
        let command = send(&format!("run-{index}"));
        if index == 0 {
            first_command = Some(command_of(&command));
        }
        assert_eq!(
            engine.queue_command(&id, command).expect("start"),
            QueueStatus::Processed
        );
        ids.push(id);
    }
    assert_eq!(engine.live_runs(), MAX_LIVE_RUNS as u64);
    let extra_chat = chat(&engine);
    let extra = send("extra");
    let err = engine
        .queue_command(&extra_chat, extra.clone())
        .expect_err("busy");
    assert!(matches!(err, EngineError::Busy));
    assert_eq!(err.to_string(), "too many live runs");
    assert_eq!(engine.live_runs(), MAX_LIVE_RUNS as u64);
    assert!(
        engine
            .command_outcome(&extra_chat, command_of(&extra))
            .is_none()
    );
    until(&engine, || harness.runs() == MAX_LIVE_RUNS).await;
    assert_eq!(harness.runs(), MAX_LIVE_RUNS);
    let state = engine.lock();
    let live = &state.live.get(&ids[0]).expect("live")[0];
    assert_eq!(live.command_id, first_command.expect("command"));
    assert_eq!(live.last_seq, 1);
}

#[tokio::test]
async fn reopen_after_a_live_run_stamps_aborted_and_does_not_rerun() {
    let tmp = Tmp::new("reopen");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    let command = send("keep going");
    let command_id = command_of(&command);
    engine.queue_command(&id, command).expect("start");
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(engine.chat_status(&id).as_deref(), Some("running"));
    let profile = engine.profile().to_path_buf();
    drop(engine);
    let store = DocsStore::open(&profile).expect("reopen store");
    let again = Arc::new(MockHarness::silent());
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock: clock.clone(),
        harnesses: vec![again.clone()],
        compaction_bytes: COMPACTION_BYTES,
    });
    assert_eq!(engine.chat_status(&id).as_deref(), Some("aborted"));
    assert_eq!(again.runs(), 0);
    assert_eq!(
        engine.command_outcome(&id, command_id).as_deref(),
        Some("processed")
    );
    assert!(
        !engine
            .message_text(&id)
            .iter()
            .any(|text| text == "aborted")
    );
}

#[test]
fn crash_after_the_mark_inserts_one_aborted_turn() {
    let tmp = Tmp::new("crash");
    let clock = Arc::new(ManualClock::new(5_000));
    let command_id = Uuid::new_v4();
    let chat_id = "chat-crash";
    let mut store = DocsStore::open(tmp.path().join("profile")).expect("store");
    put_chat(&mut store, DEVICE, chat_id, DEVICE, 5_000, false, "running");
    let doc = store.session(chat_id).expect("session");
    doc.append_command(
        DEVICE,
        DEVICE,
        &UserCommand::Send {
            command_id,
            message_id: "user-1".to_string(),
            text: "go".to_string(),
            attachments: Vec::new(),
            shown: true,
            target_bot: None,
            design_refs: Vec::new(),
        },
        5_000,
    )
    .expect("command");
    doc.set_outcome(DEVICE, command_id, Outcome::Processed)
        .expect("outcome");
    store
        .record_processed(
            &command_id.to_string(),
            &session_doc_id(chat_id),
            "processed",
            5_000,
        )
        .expect("ledger");
    store.commit(5_000).expect("commit");
    let harness = Arc::new(MockHarness::silent());
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![harness.clone()],
        compaction_bytes: COMPACTION_BYTES,
    });
    assert_eq!(harness.runs(), 0);
    assert_eq!(engine.chat_status(chat_id).as_deref(), Some("aborted"));
    let abort_id = format!("abort-{command_id}");
    let state = engine.lock();
    let view = state.store.session(chat_id).expect("session").view();
    let abort = view
        .messages
        .iter()
        .find(|message| message.id == abort_id)
        .expect("abort turn");
    assert_eq!(abort.text, "aborted");
    assert_eq!(
        view.messages
            .iter()
            .filter(|message| message.text == "aborted")
            .count(),
        1
    );
}

#[test]
fn non_terminal_journal_does_not_add_a_second_abort_message() {
    let tmp = Tmp::new("partial");
    let clock = Arc::new(ManualClock::new(5_000));
    let command_id = Uuid::new_v4();
    let chat_id = "chat-partial";
    let mut store = DocsStore::open(tmp.path().join("profile")).expect("store");
    put_chat(&mut store, DEVICE, chat_id, DEVICE, 5_000, false, "running");
    let doc = store.session(chat_id).expect("session");
    doc.append_command(
        DEVICE,
        DEVICE,
        &UserCommand::Send {
            command_id,
            message_id: "user-1".to_string(),
            text: "go".to_string(),
            attachments: Vec::new(),
            shown: true,
            target_bot: None,
            design_refs: Vec::new(),
        },
        5_000,
    )
    .expect("command");
    doc.set_outcome(DEVICE, command_id, Outcome::Processed)
        .expect("outcome");
    doc.append_message("asst", "assistant", 5_000)
        .expect("message");
    doc.append_text("asst", "body", "partial").expect("text");
    store.commit(5_000).expect("commit");
    let path = tmp
        .path()
        .join("profile")
        .join("journals")
        .join(chat_id)
        .join("run.jsonl");
    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    fs::write(
        &path,
        format!(
            "{{\"seq\":1,\"at\":5000,\"kind\":\"start\",\"command_id\":\"{command_id}\"}}\n{{\"seq\":2,\"at\":5001,\"kind\":\"event\",\"event\":{{\"type\":\"text\",\"message_id\":\"asst\",\"part_id\":\"body\",\"delta\":\"partial\"}}}}\n"
        ),
    )
    .expect("journal");
    let harness = Arc::new(MockHarness::silent());
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![harness.clone()],
        compaction_bytes: COMPACTION_BYTES,
    });
    assert_eq!(harness.runs(), 0);
    assert_eq!(engine.chat_status(chat_id).as_deref(), Some("aborted"));
    let texts = engine.message_text(chat_id);
    assert!(texts.iter().any(|text| text == "partial"));
    assert!(!texts.iter().any(|text| text == "aborted"));
    // Recovery seals the journal so the next boot does not stamp it again.
    let info = replay(&path).expect("replay");
    assert_eq!(info.last_seq, 3);
    assert!(info.terminal);
}

#[tokio::test]
async fn watchdog_interrupts_once_and_logs_the_stall() {
    let tmp = Tmp::new("watchdog");
    let clock = Arc::new(ManualClock::new(1_000_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("silent")).expect("start");
    until(&engine, || harness.runs() == 1).await;
    clock.set(1_000_000 + STALL_WATCHDOG_MS - 1);
    engine.tick();
    assert!(engine.last_watchdog().is_none());
    assert_eq!(engine.chat_status(&id).as_deref(), Some("running"));
    let log = capture_log(|| {
        clock.set(1_000_000 + STALL_WATCHDOG_MS);
        engine.tick();
        engine.tick();
    });
    assert!(log.contains("keel_engine::watchdog"), "{log}");
    assert!(log.contains(&id), "{log}");
    assert!(
        log.contains("last_seq=1") || log.contains("last_seq: 1"),
        "{log}"
    );
    assert!(log.contains("stall"), "{log}");
    until(&engine, || {
        harness
            .observed()
            .iter()
            .filter(|msg| matches!(msg, ControlMsg::Interrupt))
            .count()
            == 1
    })
    .await;
    assert_eq!(engine.chat_status(&id).as_deref(), Some("aborted"));
    assert_eq!(engine.last_watchdog().as_deref(), Some(id.as_str()));
    assert_eq!(engine.live_runs(), 1);
    clock.set(1_000_000 + STALL_WATCHDOG_MS + INTERRUPT_DEADLINE_MS - 1);
    engine.tick();
    assert_eq!(engine.live_runs(), 1);
    clock.set(1_000_000 + STALL_WATCHDOG_MS + INTERRUPT_DEADLINE_MS);
    engine.tick();
    assert_eq!(engine.live_runs(), 0);
    assert_eq!(
        harness
            .observed()
            .iter()
            .filter(|msg| matches!(msg, ControlMsg::Interrupt))
            .count(),
        1
    );
    assert_eq!(engine.chat_status(&id).as_deref(), Some("aborted"));
}

#[tokio::test]
async fn stopping_one_subagent_reaches_the_run_and_keeps_it_going() {
    let tmp = Tmp::new("stop-subagent");
    let clock = Arc::new(ManualClock::new(8_000));
    let harness = Arc::new(MockHarness::script(vec![
        sub_started("sa-002"),
        Step::Wait,
        Step::Wait,
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    let idle_stop = UserCommand::StopSubagent {
        command_id: Uuid::new_v4(),
        subagent_id: "sa-001".into(),
    };
    assert_eq!(
        engine.queue_command(&id, idle_stop).expect("idle stop"),
        QueueStatus::Rejected,
        "nothing to stop without a run"
    );
    engine.queue_command(&id, send("first")).expect("start");
    until(&engine, || {
        engine.lock().live[&id][0].open_children.contains("sa-002")
    })
    .await;
    assert_eq!(
        engine
            .queue_command(
                &id,
                UserCommand::StopSubagent {
                    command_id: Uuid::new_v4(),
                    subagent_id: "not-running".into(),
                }
            )
            .unwrap(),
        QueueStatus::Rejected
    );
    let stop = UserCommand::StopSubagent {
        command_id: Uuid::new_v4(),
        subagent_id: "sa-002".into(),
    };
    assert_eq!(
        engine.queue_command(&id, stop).expect("stop"),
        QueueStatus::Processed
    );
    until(&engine, || harness.observed().len() == 1).await;
    assert_eq!(
        harness.observed(),
        vec![ControlMsg::StopSubagent {
            id: "sa-002".into()
        }]
    );
    assert_eq!(engine.live_runs(), 1);
    assert_eq!(engine.chat_status(&id).as_deref(), Some("running"));
}

#[tokio::test]
async fn interrupt_deadline_drops_the_stream_once() {
    let tmp = Tmp::new("deadline");
    let clock = Arc::new(ManualClock::new(8_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("first")).expect("start");
    until(&engine, || harness.runs() == 1).await;
    let later = send("later");
    let later_id = command_of(&later);
    assert_eq!(
        engine.queue_command(&id, later).expect("queue"),
        QueueStatus::Queued
    );
    assert!(engine.command_outcome(&id, later_id).is_none());
    let interrupt = UserCommand::Interrupt {
        command_id: Uuid::new_v4(),
    };
    assert_eq!(
        engine.queue_command(&id, interrupt).expect("interrupt"),
        QueueStatus::Processed
    );
    until(&engine, || harness.observed().len() == 1).await;
    assert_eq!(harness.observed(), vec![ControlMsg::Interrupt]);
    assert_eq!(engine.live_runs(), 1);
    assert_eq!(engine.chat_status(&id).as_deref(), Some("running"));
    clock.set(8_000 + INTERRUPT_DEADLINE_MS - 1);
    engine.tick();
    assert_eq!(engine.live_runs(), 1);
    clock.set(8_000 + INTERRUPT_DEADLINE_MS);
    engine.tick();
    until(&engine, || harness.runs() == 2).await;
    assert_eq!(harness.runs(), 2);
    assert_eq!(harness.initial_text(), "later");
    assert_eq!(
        harness
            .observed()
            .iter()
            .filter(|msg| matches!(msg, ControlMsg::Interrupt))
            .count(),
        1
    );
    assert_eq!(
        engine.command_outcome(&id, later_id).as_deref(),
        Some("processed")
    );
    assert_eq!(engine.live_runs(), 1);
}

#[tokio::test]
async fn idle_interrupt_and_answer_are_rejected() {
    let tmp = Tmp::new("idle");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    assert_eq!(
        engine
            .queue_command(
                &id,
                UserCommand::Interrupt {
                    command_id: Uuid::new_v4(),
                },
            )
            .expect("interrupt"),
        QueueStatus::Rejected
    );
    assert_eq!(
        engine
            .queue_command(
                &id,
                UserCommand::Answer {
                    command_id: Uuid::new_v4(),
                    question_id: "q".to_string(),
                    answers: Vec::new(),
                },
            )
            .expect("answer"),
        QueueStatus::Rejected
    );
    engine.drive().await;
    assert_eq!(harness.runs(), 0);
    assert_eq!(engine.chat_status(&id).as_deref(), Some("idle"));
}

#[tokio::test]
async fn idle_steer_becomes_the_next_prompt() {
    let tmp = Tmp::new("steer-idle");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    assert_eq!(
        engine
            .queue_command(
                &id,
                UserCommand::Steer {
                    command_id: Uuid::new_v4(),
                    message_id: "steer-1".to_string(),
                    text: "promoted".to_string(),
                },
            )
            .expect("steer"),
        QueueStatus::Processed
    );
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(harness.initial_text(), "promoted");
    assert!(
        engine
            .message_text(&id)
            .iter()
            .any(|text| text == "promoted")
    );
}

/// Two chats stream at once: their output (and heartbeats through a long
/// quiet tool call) must not reorder the sidebar. A prompt lifts its chat.
#[tokio::test]
async fn streaming_never_reorders_and_a_prompt_moves_to_top() {
    let tmp = Tmp::new("attention-order");
    let clock = Arc::new(ManualClock::new(1_000_000));
    let text = |delta: &str| {
        Step::Emit(AgentEvent::Text {
            message_id: "m".to_string(),
            part_id: "p".to_string(),
            delta: delta.to_string(),
            subagent: None,
        })
    };
    let harness = Arc::new(MockHarness::script(vec![
        text("a"),
        Step::Wait,
        text("b"),
        Step::Wait,
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let older = chat(&engine);
    engine
        .queue_command(&older, send("first"))
        .expect("start older");
    until(&engine, || harness.runs() == 1).await;
    clock.set(1_000_010);
    let newer = chat(&engine);
    engine
        .queue_command(&newer, send("second"))
        .expect("start newer");
    until(&engine, || harness.runs() == 2).await;
    let expected = vec![newer.clone(), older.clone()];
    assert_eq!(engine.attention_order(clock.now_ms()), expected);

    // Both streams commit their text, several times over.
    for step in 1..=5 {
        clock.set(1_000_010 + step * STREAM_COMMIT_MS);
        engine.tick();
        engine.drive().await;
        assert_eq!(
            engine.attention_order(clock.now_ms()),
            expected,
            "commit {step}"
        );
    }
    assert!(engine.message_text(&older).iter().any(|t| t.contains('a')));

    // A long quiet stretch: heartbeats keep both running, in place.
    for step in 1..=6 {
        clock.set(1_000_010 + step * 15_000);
        engine.tick();
        assert_eq!(
            engine.attention_order(clock.now_ms()),
            expected,
            "quiet {step}"
        );
    }
    assert_eq!(engine.chat_status(&older).as_deref(), Some("running"));

    // The user prompts the older chat: it moves to the top.
    clock.set(1_200_000);
    assert_eq!(
        engine.queue_command(&older, steer("go on")).expect("steer"),
        QueueStatus::Processed
    );
    let lifted = vec![older.clone(), newer.clone()];
    assert_eq!(engine.attention_order(clock.now_ms()), lifted);
    // ...and its new output still doesn't move anything.
    until(&engine, || harness.observed().len() == 1).await;
    for _ in 0..8 {
        engine.drive().await;
    }
    clock.set(1_200_000 + STREAM_COMMIT_MS);
    engine.tick();
    assert!(
        engine.message_text(&older).iter().any(|t| t.contains('b')),
        "{:?}",
        engine.message_text(&older)
    );
    assert_eq!(engine.attention_order(clock.now_ms()), lifted);
}

#[tokio::test]
async fn steer_is_observed_before_the_turn_ends() {
    let tmp = Tmp::new("steer-live");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Text {
            message_id: "m".to_string(),
            part_id: "p".to_string(),
            delta: "a".to_string(),
            subagent: None,
        }),
        Step::Wait,
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(
        engine
            .queue_command(
                &id,
                UserCommand::Steer {
                    command_id: Uuid::new_v4(),
                    message_id: "steer-2".to_string(),
                    text: "turn left".to_string(),
                },
            )
            .expect("steer"),
        QueueStatus::Processed
    );
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    assert_eq!(harness.runs(), 1);
    assert_eq!(
        harness.observed(),
        vec![ControlMsg::Steer {
            text: "turn left".to_string(),
        }]
    );
}

#[tokio::test]
async fn chat_permission_updates_reach_the_same_live_run() {
    let tmp = Tmp::new("live-permission");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent().with_all_permissions());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).unwrap();
    until(&engine, || harness.runs() == 1).await;

    engine.set_chat_permission(&id, "auto_edit").unwrap();
    engine.set_chat_permission(&id, "auto_edit").unwrap();
    engine.set_chat_permission(&id, "ask").unwrap();
    until(&engine, || harness.observed().len() >= 2).await;
    assert_eq!(
        harness.observed(),
        [
            ControlMsg::SetPermission(PermissionMode::AutoEdit),
            ControlMsg::SetPermission(PermissionMode::Ask),
        ]
    );
    assert_eq!(harness.runs(), 1);
    assert_eq!(engine.chat_status(&id).as_deref(), Some("running"));
}

#[tokio::test]
async fn question_then_answer_reaches_the_mock() {
    let question = UserInputQuestion {
        id: "q1".to_string(),
        kind: QuestionKind::Confirm,
        prompt: "ship it?".to_string(),
        options: Vec::new(),
        required: true,
        header: None,
        context: None,
        tool: None,
        multi: false,
        other: false,
    };
    let tmp = Tmp::new("answer");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Question {
            id: "ask".to_string(),
            questions: vec![question],
            subagent: None,
        }),
        Step::Wait,
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("awaiting_input")
    })
    .await;
    let answers = vec![UserInputAnswer {
        question_id: "q1".to_string(),
        kind: QuestionKind::Confirm,
        value: "yes".to_string(),
    }];
    assert_eq!(
        engine
            .queue_command(
                &id,
                UserCommand::Answer {
                    command_id: Uuid::new_v4(),
                    question_id: "ask".to_string(),
                    answers: answers.clone(),
                },
            )
            .expect("answer"),
        QueueStatus::Processed
    );
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    assert_eq!(harness.observed(), vec![ControlMsg::Answer { answers }]);
    assert_eq!(
        receipt_of(&engine, &id, "q1").map(|r| r.decision),
        Some(keel_proto::Decision::Answered)
    );
}

#[test]
fn obsolete_chat_streams_do_not_accumulate() {
    let tmp = Tmp::new("obsolete-chat-streams");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let first = chat(&engine);
    let second = chat(&engine);
    let (viewer, _viewer_rx) = Outbound::pair();
    let (other, other_rx) = Outbound::pair();
    let call = |method: &str, params, outbound: &Outbound| -> Value {
        let response = engine
            .handle(
                &RpcRequest {
                    id: "call".into(),
                    method: method.into(),
                    params,
                },
                outbound,
            )
            .expect("handled RPC");
        let response: Value = serde_json::from_str(&response).unwrap();
        assert!(response.get("error").is_none(), "{response}");
        response["result"].clone()
    };
    let subscribe = |id: &str, outbound: &Outbound| {
        call("subscribe_chat", json!({ "chat_id": id }), outbound)["stream"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let unsubscribe = |stream: &str, outbound: &Outbound| {
        call("unsubscribe_chat", json!({ "stream": stream }), outbound);
    };

    let registry = call("subscribe_registry", json!({}), &viewer)["stream"].clone();
    let unrelated = subscribe(&first, &other);
    let parallel = subscribe(&first, &viewer);
    let mut active = subscribe(&first, &viewer);
    unsubscribe(&unrelated, &viewer);
    for i in 0..32 {
        let previous = std::mem::replace(
            &mut active,
            subscribe(if i % 2 == 0 { &second } else { &first }, &viewer),
        );
        unsubscribe(&previous, &viewer);
        unsubscribe(&previous, &viewer);
        let state = engine.lock();
        assert_eq!(state.subs.len(), 4);
        assert!(state.subs.iter().any(|s| s.stream == active));
    }
    unsubscribe(registry.as_str().unwrap(), &viewer);
    unsubscribe(&active, &viewer);
    {
        let state = engine.lock();
        assert_eq!(state.subs.len(), 3);
        assert!(state.subs.iter().any(|s| s.stream == unrelated));
        assert!(state.subs.iter().any(|s| s.stream == parallel));
        assert!(
            state
                .subs
                .iter()
                .any(|s| Some(s.stream.as_str()) == registry.as_str())
        );
    }
    drop(other_rx);
    engine.tick();
    assert_eq!(engine.lock().subs.len(), 2);
}

#[tokio::test]
async fn model_retry_is_live_only_scoped_to_the_run_and_cleared_on_termination() {
    use keel_proto::event::ModelRetry;
    use keel_proto::{RpcStreamItem, SubscribeEvent};

    let tmp = Tmp::new("model-retry");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let project = tmp.path().join("work");
    fs::create_dir(&project).unwrap();
    let chat_id = engine
        .create_chat(project.to_str().unwrap(), "mock", "mock")
        .unwrap();

    let subscribe = |id: &str| {
        let (outbound, receiver) = Outbound::pair();
        let reply = engine.rpc_subscribe_chat(id, &json!({"chat_id": chat_id}), &outbound);
        assert!(reply.contains("\"stream\":"), "{reply}");
        receiver
    };
    let mut early = subscribe("early");
    engine
        .queue_command(&chat_id, send("Compute in the fixture"))
        .unwrap();
    let run_id = engine.lock().live[&chat_id][0].run_id.clone();

    let emit = |event: AgentEvent| {
        engine.apply(super::RunEvent::Agent {
            chat_id: chat_id.clone(),
            run_id: run_id.clone(),
            event,
        });
    };
    let updates = |rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>| {
        let mut records = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            let item: RpcStreamItem = serde_json::from_str(&frame).unwrap();
            if let SubscribeEvent::ModelRetry { run_id: id, retry } = item.event {
                assert_eq!(id, run_id);
                records.push(retry);
            }
        }
        records
    };

    let retry1 = ModelRetry {
        attempt: 1,
        delay_ms: 350,
    };
    let retry2 = ModelRetry {
        attempt: 2,
        delay_ms: 900,
    };
    emit(AgentEvent::ModelRetry {
        retry: Some(retry1),
    });
    emit(AgentEvent::ModelRetry {
        retry: Some(retry2),
    });
    assert_eq!(updates(&mut early), [Some(retry1), Some(retry2)]);
    let mut late = subscribe("late");
    assert_eq!(updates(&mut late), [Some(retry2)]);
    assert_eq!(engine.chat_status(&chat_id).as_deref(), Some("running"));

    emit(AgentEvent::ModelRetry { retry: None });
    assert_eq!(updates(&mut early), [None]);
    assert_eq!(updates(&mut late), [None]);
    emit(AgentEvent::ModelRetry {
        retry: Some(retry1),
    });
    emit(AgentEvent::Done {
        status: TurnStatus::Interrupted {},
    });
    assert_eq!(updates(&mut early), [Some(retry1), None]);
    assert_eq!(updates(&mut late), [Some(retry1), None]);
    assert!(updates(&mut subscribe("finished")).is_empty());

    let path = super::journal::journal_path(&tmp.path().join("profile"), &chat_id, &run_id);
    assert!(!fs::read_to_string(&path).unwrap().contains("model_retry"));
    assert!(replay(&path).unwrap().terminal);
}

#[tokio::test]
async fn subscribe_chat_replays_unanswered_questions() {
    let question = UserInputQuestion {
        id: "perm-1".to_string(),
        kind: QuestionKind::Confirm,
        prompt: "Allow edit?".to_string(),
        options: Vec::new(),
        required: true,
        header: None,
        context: None,
        tool: None,
        multi: false,
        other: false,
    };
    let tmp = Tmp::new("resubscribe-question");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Question {
            id: "perm-1".to_string(),
            questions: vec![question.clone()],
            subagent: None,
        }),
        Step::Wait,
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("awaiting_input")
    })
    .await;

    let (outbound, mut rx) = Outbound::pair();
    let reply = engine.rpc_subscribe_chat("sub-late", &json!({ "chat_id": &id }), &outbound);
    assert!(reply.contains("\"stream\":"), "{reply}");

    let mut replayed = None;
    while let Ok(frame) = rx.try_recv() {
        let wire: Value = serde_json::from_str(&frame).expect("stream frame");
        if wire["event"]["agent_event"]["type"] == "question" {
            replayed = Some(wire["event"]["agent_event"].clone());
        }
    }
    let replayed = replayed.expect("expected replayed pending question on subscribe_chat");
    assert_eq!(replayed["id"], "perm-1");
    assert_eq!(replayed["questions"][0]["prompt"], "Allow edit?");
}

/// The receipt a settled question left in the chat's doc.
fn receipt_of(engine: &Engine, chat_id: &str, question_id: &str) -> Option<keel_proto::Receipt> {
    let state = engine.lock();
    let view = state.store.session(chat_id)?.view();
    view.messages.iter().find_map(|message| {
        message.parts.iter().find_map(|part| match part {
            PartView::Tool(row)
                if row.tool_id == format!("receipt-{question_id}")
                    && row.name == keel_proto::RECEIPT_TOOL =>
            {
                keel_proto::Receipt::from_summary(&row.summary)
            }
            _ => None,
        })
    })
}

#[tokio::test]
async fn permission_answer_and_stop_leave_receipts() {
    let mut ask = UserInputQuestion::new(
        "p1",
        QuestionKind::Select,
        "Allow navigate?",
        vec![
            keel_proto::QuestionOption::new("always", "Always")
                .with_role(keel_proto::OptionRole::AllowAlways),
            keel_proto::QuestionOption::new("once", "Allow")
                .with_role(keel_proto::OptionRole::AllowOnce),
        ],
        true,
    );
    ask.tool = Some(keel_proto::ToolAsk {
        name: "navigate".into(),
        source: Some("keel-browser".into()),
        description: None,
        args: vec![("url".into(), "https://example.com".into())],
    });
    let mut second = ask.clone();
    second.id = "p2".into();
    let tmp = Tmp::new("receipts");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Question {
            id: "a".into(),
            questions: vec![ask],
            subagent: None,
        }),
        Step::Wait,
        Step::Emit(AgentEvent::Question {
            id: "b".into(),
            questions: vec![second],
            subagent: None,
        }),
        Step::Wait,
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Interrupted {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("awaiting_input")
    })
    .await;
    let answers = vec![UserInputAnswer {
        question_id: "p1".into(),
        kind: QuestionKind::Select,
        value: "once".into(),
    }];
    engine
        .queue_command(
            &id,
            UserCommand::Answer {
                command_id: Uuid::new_v4(),
                question_id: "a".into(),
                answers,
            },
        )
        .expect("answer");
    let first = receipt_of(&engine, &id, "p1").expect("receipt");
    assert_eq!(first.decision, keel_proto::Decision::Allowed);
    assert_eq!(
        first.tool.as_ref().map(|t| t.name.as_str()),
        Some("navigate")
    );
    until(&engine, || {
        receipt_of(&engine, &id, "p2").is_none()
            && engine.chat_status(&id).as_deref() == Some("awaiting_input")
    })
    .await;
    engine
        .queue_command(
            &id,
            UserCommand::Interrupt {
                command_id: Uuid::new_v4(),
            },
        )
        .expect("stop");
    assert_eq!(
        receipt_of(&engine, &id, "p2").map(|r| r.decision),
        Some(keel_proto::Decision::Stopped)
    );
}

#[tokio::test]
async fn text_folds_after_one_hundred_twenty_milliseconds() {
    let tmp = Tmp::new("fold");
    let clock = Arc::new(ManualClock::new(1_000_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Text {
            message_id: "assistant-1".to_string(),
            part_id: "p".to_string(),
            delta: "zeta".to_string(),
            subagent: None,
        }),
        Step::Wait,
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("prompt")).expect("start");
    until(&engine, || engine.message_text(&id).len() >= 2).await;
    assert!(
        !engine
            .message_text(&id)
            .iter()
            .any(|text| text.contains("zeta")),
        "{:?}",
        engine.message_text(&id)
    );
    clock.set(1_000_000 + STREAM_COMMIT_MS - 1);
    engine.tick();
    assert!(
        !engine
            .message_text(&id)
            .iter()
            .any(|text| text.contains("zeta"))
    );
    clock.set(1_000_000 + STREAM_COMMIT_MS);
    engine.tick();
    assert!(
        engine
            .message_text(&id)
            .iter()
            .any(|text| text.contains("zeta"))
    );
    let root = engine.profile().join("journals").join(&id);
    let entry = fs::read_dir(&root)
        .expect("journals")
        .next()
        .expect("file")
        .expect("entry");
    let recorded = fs::read_to_string(entry.path()).expect("jsonl");
    assert!(recorded.contains("\"kind\":\"start\""));
    assert!(recorded.contains("zeta"));
}

#[tokio::test]
async fn snapshot_flushes_on_seal_and_on_the_five_second_interval() {
    let tmp = Tmp::new("flush");
    let clock = Arc::new(ManualClock::new(2_000_000));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    let before = engine.flush_count();
    engine.queue_command(&id, send("seal")).expect("start");
    let queued = engine.flush_count();
    assert!(queued > before);
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    assert!(engine.flush_count() > queued);
    assert!(
        engine
            .message_text(&id)
            .iter()
            .any(|text| text.contains("ok"))
    );

    let clock = Arc::new(ManualClock::new(3_000_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Text {
            message_id: "assistant-2".to_string(),
            part_id: "p".to_string(),
            delta: "interval".to_string(),
            subagent: None,
        }),
        Step::Wait,
    ]));
    let tmp = Tmp::new("interval");
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("prompt")).expect("start");
    until(&engine, || engine.message_text(&id).len() >= 2).await;
    let mid = engine.flush_count();
    clock.set(3_000_000 + SNAPSHOT_FLUSH_MS - 1);
    engine.tick();
    assert_eq!(engine.flush_count(), mid);
    clock.set(3_000_000 + SNAPSHOT_FLUSH_MS);
    engine.tick();
    assert_eq!(engine.flush_count(), mid + 1);
}

#[tokio::test]
async fn compaction_shrinks_the_snapshot_and_keeps_the_text() {
    let tmp = Tmp::new("compact");
    let clock = Arc::new(ManualClock::new(9_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, 1024);
    let id = chat(&engine);
    let before = {
        let state = engine.lock();
        let doc = state.store.session(&id).expect("session");
        doc.append_message("bulk", "user", 9_000).expect("message");
        for _ in 0..3_000 {
            doc.append_text("bulk", "body", "q").expect("text");
        }
        doc.export_snapshot().expect("snapshot").len()
    };
    assert!(before > 1024, "fixture snapshot is {before} bytes");
    engine.maintenance();
    let after = engine.snapshot_len(&id);
    assert!(after < before, "snapshot {before} -> {after}");
    let text = engine
        .message_text(&id)
        .into_iter()
        .find(|text| text.contains('q'))
        .expect("text");
    assert_eq!(text.len(), 3_000);
}

#[test]
fn retention_collapses_old_turns_and_deletes_old_journals() {
    let tmp = Tmp::new("retain");
    let now = RETAIN_MS + 86_400_000;
    let clock = Arc::new(ManualClock::new(now));
    let mut store = DocsStore::open(tmp.path().join("profile")).expect("store");
    put_chat(&mut store, DEVICE, "kept", DEVICE, now, false, "idle");
    let doc = store.session("kept").expect("session");
    doc.append_message("old-user", "user", 1_000).expect("user");
    doc.append_text("old-user", "body", "ancient user")
        .expect("text");
    doc.append_message("old-assistant", "assistant", 2_000)
        .expect("assistant");
    doc.append_text("old-assistant", "body", "ancient assistant")
        .expect("text");
    doc.append_message("old-tool", "tool", 3_000).expect("tool");
    doc.upsert_tool(
        "old-tool",
        &ToolRow {
            tool_id: "t1".to_string(),
            name: "read".to_string(),
            state: "done".to_string(),
            summary: "secret-summary".to_string(),
            input_bytes: 4,
            output_bytes: 8,
            detail: String::new(),
            images: Vec::new(),
            ..ToolRow::default()
        },
    )
    .expect("tool row");
    doc.append_message("fresh", "user", now).expect("fresh");
    doc.append_text("fresh", "body", "still here")
        .expect("text");
    store.commit(now).expect("commit");
    let journals = tmp.path().join("profile").join("journals").join("kept");
    fs::create_dir_all(&journals).expect("journals");
    let old = journals.join("old.jsonl");
    let fresh_file = journals.join("fresh.jsonl");
    fs::write(&old, "{}\n").expect("old journal");
    File::options()
        .write(true)
        .open(&old)
        .expect("old file")
        .set_modified(UNIX_EPOCH)
        .expect("mtime");
    fs::write(&fresh_file, "{}\n").expect("fresh journal");
    let harness = Arc::new(MockHarness::silent());
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![harness],
        compaction_bytes: COMPACTION_BYTES,
    });
    let texts = engine.message_text("kept");
    assert!(
        texts.iter().any(|text| text == "earlier turns omitted"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("still here")),
        "{texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("ancient")),
        "{texts:?}"
    );
    let state = engine.lock();
    let view = state.store.session("kept").expect("session").view();
    let tool = view.messages.iter().find_map(|message| {
        message.parts.iter().find_map(|part| match part {
            PartView::Tool(row) if row.tool_id == "t1" => Some(row.summary.clone()),
            _ => None,
        })
    });
    assert_eq!(tool.as_deref(), Some(""));
    drop(state);
    assert!(!old.exists());
    assert!(fresh_file.exists());
}

#[test]
fn warm_open_caps_at_thirty_and_subscribe_opens_the_cold_chat() {
    let tmp = Tmp::new("warm");
    let now = 2_000_000_000_i64;
    let clock = Arc::new(ManualClock::new(now));
    let mut store = DocsStore::open(tmp.path().join("profile")).expect("store");
    for index in 0..31 {
        put_chat(
            &mut store,
            DEVICE,
            &format!("c{index:02}"),
            DEVICE,
            now - index,
            false,
            "idle",
        );
    }
    put_chat(
        &mut store,
        DEVICE,
        "old",
        DEVICE,
        now - WARM_MS - 1,
        false,
        "idle",
    );
    put_chat(&mut store, DEVICE, "arch", DEVICE, now, true, "idle");
    store.commit(now).expect("commit");
    drop(store);
    // WARM_OPEN: a lazy store imports only the warm sessions at boot.
    let store = DocsStore::open_lazy(tmp.path().join("profile")).expect("lazy store");
    let harness = Arc::new(MockHarness::silent());
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![harness],
        compaction_bytes: COMPACTION_BYTES,
    });
    assert_eq!(engine.warm_chat_ids().len(), WARM_CAP);
    assert!(engine.is_warm("c00"));
    assert!(!engine.is_warm("c30"));
    assert!(!engine.is_warm("old"));
    assert!(!engine.is_warm("arch"));
    let loaded = |id: &str| engine.lock().store.session(id).is_some();
    assert!(loaded("c00"));
    assert!(!loaded("c30"));
    assert!(!loaded("old"));
    let (outbound, _rx) = Outbound::pair();
    let body = engine
        .handle(
            &RpcRequest {
                id: "sub".to_string(),
                method: "subscribe_chat".to_string(),
                params: json!({ "chat_id": "c30" }),
            },
            &outbound,
        )
        .expect("subscribe");
    assert!(body.contains("\"stream\":\"s"), "{body}");
    assert!(engine.is_warm("c30"));
    assert!(loaded("c30"));
    assert_eq!(engine.warm_chat_ids().len(), WARM_CAP + 1);
}

#[test]
fn other_device_queues_without_a_run() {
    let tmp = Tmp::new("guest");
    let clock = Arc::new(ManualClock::new(5_000));
    let mut store = DocsStore::open(tmp.path().join("profile")).expect("store");
    put_chat(
        &mut store,
        "other-device",
        "guest",
        "other-device",
        5_000,
        false,
        "idle",
    );
    store.commit(5_000).expect("commit");
    let harness = Arc::new(MockHarness::silent());
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![harness.clone()],
        compaction_bytes: COMPACTION_BYTES,
    });
    let command = send("from elsewhere");
    let command_id = command_of(&command);
    assert_eq!(
        engine.queue_command("guest", command).expect("queue"),
        QueueStatus::Queued
    );
    assert_eq!(harness.runs(), 0);
    assert!(engine.command_outcome("guest", command_id).is_none());
}

#[test]
fn lock_loser_does_not_open_sqlite() {
    let tmp = Tmp::new("lock");
    let held = match try_lock(&tmp.path().join("engine.lock")).expect("lock") {
        LockResult::Acquired(lock) => lock,
        LockResult::Held => panic!("lock already held"),
    };
    let opened = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&opened);
    let root = tmp.path().to_path_buf();
    let config = BootConfig {
        data_dir: tmp.path().to_path_buf(),
        port: free_port(),
        mode: Mode::Headless,
        hello_budget: Duration::from_millis(30),
        retry_for: Duration::from_millis(0),
    };
    let outcome = boot(&config, move || {
        flag.store(true, Ordering::SeqCst);
        let layout = Layout::open(&root).map_err(|err| err.to_string())?;
        let profile = layout.profile_dir();
        let _store = DocsStore::open(profile).map_err(|err| err.to_string())?;
        Ok(Identity {
            device_id: layout.device_id().to_string(),
            scope: "local".to_string(),
        })
    })
    .expect("boot");
    assert!(matches!(outcome, BootOutcome::EngineLockHeld));
    assert!(!opened.load(Ordering::SeqCst));
    assert!(!tmp.path().join("profiles/local/store.sqlite").exists());
    drop(held);
}

#[test]
fn subscribe_and_live_events_cross_the_duplex() {
    let tmp = Tmp::new("duplex");
    let store_slot: Arc<Mutex<Option<DocsStore>>> = Arc::new(Mutex::new(None));
    let ident_slot: Arc<Mutex<Option<Identity>>> = Arc::new(Mutex::new(None));
    let store_for_open = Arc::clone(&store_slot);
    let ident_for_open = Arc::clone(&ident_slot);
    let root = tmp.path().to_path_buf();
    let config = BootConfig {
        data_dir: tmp.path().to_path_buf(),
        port: free_port(),
        mode: Mode::Headless,
        hello_budget: Duration::from_millis(30),
        retry_for: Duration::from_millis(0),
    };
    let outcome = boot(&config, move || {
        let layout = Layout::open(&root).map_err(|err| err.to_string())?;
        let profile = layout.profile_dir();
        let store = DocsStore::open(profile).map_err(|err| err.to_string())?;
        let identity = Identity {
            device_id: layout.device_id().to_string(),
            scope: "local".to_string(),
        };
        *store_for_open.lock().expect("store") = Some(store);
        *ident_for_open.lock().expect("identity") = Some(identity.clone());
        Ok(identity)
    })
    .expect("boot");
    let BootOutcome::Engine(guard) = outcome else {
        panic!("expected the engine");
    };
    let store = store_slot.lock().expect("store").take().expect("opened");
    let identity = ident_slot
        .lock()
        .expect("identity")
        .take()
        .expect("identity");
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Text {
            message_id: "live-1".to_string(),
            part_id: "p".to_string(),
            delta: "streamed".to_string(),
            subagent: None,
        }),
        Step::Wait,
    ]));
    let engine = Engine::open(EngineConfig {
        store,
        device_id: identity.device_id.clone(),
        scope: identity.scope,
        clock: Arc::new(super::SystemClock),
        harnesses: vec![harness],
        compaction_bytes: COMPACTION_BYTES,
    });
    guard.install_host(Arc::new(engine));
    fs::create_dir_all("/tmp/keel-work").expect("work dir");
    guard
        .duplex_write(r#"{"id":"c1","method":"hello","params":{"token":"","proto":1}}"#)
        .expect("hello");
    let hello = frame_json(&guard.duplex_read().expect("hello reply"));
    assert!(hello.contains("\"proto\":1"), "{hello}");
    assert!(hello.contains("\"scope\":\"local\""), "{hello}");
    guard
        .duplex_write(r#"{"id":"c2","method":"engine_status","params":{}}"#)
        .expect("status");
    let status = frame_json(&guard.duplex_read().expect("status reply"));
    assert_eq!(status, STATUS_IDLE);
    let (created, _) = rpc(
        &guard,
        "make",
        "create_chat",
        json!({
            "cwd": "/tmp/keel-work",
            "harness": "mock",
            "model": "mock",
            "title": "Chat"
        }),
    );
    let created: Value = serde_json::from_str(&created).expect("create json");
    let chat_id = created["result"]["chat_id"]
        .as_str()
        .expect("chat")
        .to_string();
    let space_id = created["result"]["space_id"]
        .as_str()
        .expect("space")
        .to_string();
    assert_eq!(chat_id.len(), 36);
    assert_eq!(space_id.len(), 36);
    let (listed, _) = rpc(&guard, "h1", "list_harnesses", json!({}));
    assert_eq!(
        listed,
        r#"{"id":"h1","result":{"harnesses":[{"id":"mock","display_name":"Mock","installed":true,"version":"0","permission_modes":["ask"],"external":false,"supports_plan":true,"supports_model_selection":true}]}}"#
    );
    let (registry, registry_events) = rpc(&guard, "r1", "subscribe_registry", json!({}));
    assert_eq!(registry, r#"{"id":"r1","result":{"stream":"s1"}}"#);
    let registry_blob = registry_events.join("\n");
    assert!(registry_blob.contains("mirror_diff"), "{registry_blob}");
    assert!(
        registry_blob.contains(&format!("chats.{chat_id}")),
        "{registry_blob}"
    );
    let (subscribed, _) = rpc(
        &guard,
        "s1",
        "subscribe_chat",
        json!({ "chat_id": chat_id }),
    );
    assert_eq!(subscribed, r#"{"id":"s1","result":{"stream":"s2"}}"#);
    let command = UserCommand::Send {
        command_id: Uuid::new_v4(),
        message_id: "user-live".to_string(),
        text: "hello".to_string(),
        attachments: Vec::new(),
        shown: true,
        target_bot: None,
        design_refs: Vec::new(),
    };
    let (queued, mut queued_events) = rpc(
        &guard,
        "q1",
        "queue_command",
        json!({
            "chat_id": chat_id,
            "command": serde_json::to_value(&command).expect("command")
        }),
    );
    assert_eq!(queued, r#"{"id":"q1","result":{"status":"processed"}}"#);
    let (running, _) = rpc(&guard, "c9", "engine_status", json!({}));
    assert_eq!(
        running,
        r#"{"id":"c9","result":{"scope":"local","lock":true,"live_runs":1,"last_watchdog":null}}"#
    );
    let mut saw_live = queued_events
        .iter()
        .any(|frame| frame.contains("\"type\":\"live\""));
    if !saw_live {
        for _ in 0..20 {
            if let Ok(raw) = guard.duplex_read_timeout(Duration::from_millis(100)) {
                let text = frame_json(&raw);
                saw_live = text.contains("\"type\":\"live\"") && text.contains("streamed");
                queued_events.push(text);
                if saw_live {
                    break;
                }
            }
        }
    }
    assert!(saw_live, "{queued_events:?}");
    let (unknown, _) = rpc(&guard, "u1", "install", json!({}));
    assert_eq!(
        unknown,
        r#"{"id":"u1","error":{"code":"unknown_method","message":"no such method"}}"#
    );
    let (still, _) = rpc(&guard, "c2", "engine_status", json!({}));
    assert!(still.contains("\"live_runs\":1"), "{still}");

    // Test set_archived
    let (arch, _) = rpc(
        &guard,
        "a1",
        "set_archived",
        json!({ "chat_id": chat_id, "archived": true }),
    );
    assert_eq!(arch, r#"{"id":"a1","result":{}}"#);

    // Test rename_chat
    let (rc, _) = rpc(
        &guard,
        "rc1",
        "rename_chat",
        json!({ "chat_id": chat_id, "title": "Renamed" }),
    );
    assert_eq!(rc, r#"{"id":"rc1","result":{}}"#);

    // Test rename_space
    let (rs, _) = rpc(
        &guard,
        "rs1",
        "rename_space",
        json!({ "space_id": space_id, "name": "Renamed Space" }),
    );
    assert_eq!(rs, r#"{"id":"rs1","result":{}}"#);

    // Test delete_chats: an unknown id is refused, a real one tombstoned.
    let (bad, _) = rpc(
        &guard,
        "dc0",
        "delete_chats",
        json!({ "chat_ids": ["nope"] }),
    );
    assert!(bad.contains("bad_params"), "{bad}");
    let (dc, _) = rpc(
        &guard,
        "dc1",
        "delete_chats",
        json!({ "chat_ids": [chat_id] }),
    );
    assert_eq!(dc, r#"{"id":"dc1","result":{}}"#);

    // Test delete_space
    let (ds, _) = rpc(
        &guard,
        "ds1",
        "delete_space",
        json!({ "space_id": space_id }),
    );
    assert_eq!(ds, r#"{"id":"ds1","result":{}}"#);
}

#[tokio::test]
async fn native_session_file_is_the_next_resume() {
    let tmp = Tmp::new("resume");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat_id = chat(&engine);
    engine.testing_put_native(&chat_id, "sess-1", "/tmp/native-session.jsonl");
    assert_eq!(
        engine.testing_native_meta(&chat_id),
        "/tmp/native-session.jsonl"
    );
    engine.queue_command(&chat_id, send("resume")).unwrap();
    until(&engine, || harness.runs() >= 1).await;
    assert_eq!(
        harness.resumed().as_deref(),
        Some("/tmp/native-session.jsonl")
    );
}

#[tokio::test]
async fn worktree_toggle_default_off_and_on_with_removal() {
    let tmp = Tmp::new("worktree");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);

    let repo_dir = tmp.path().join("my-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let _ = repo::run_git_cmd(&repo_dir, &["init"], repo::GIT_TIMEOUT).await;
    let _ = repo::run_git_cmd(
        &repo_dir,
        &["config", "user.name", "Test"],
        repo::GIT_TIMEOUT,
    )
    .await;
    let _ = repo::run_git_cmd(
        &repo_dir,
        &["config", "user.email", "test@test.com"],
        repo::GIT_TIMEOUT,
    )
    .await;
    std::fs::write(repo_dir.join("code.txt"), b"initial code\n").unwrap();
    let _ = repo::run_git_cmd(&repo_dir, &["add", "code.txt"], repo::GIT_TIMEOUT).await;
    let _ = repo::run_git_cmd(&repo_dir, &["commit", "-m", "init"], repo::GIT_TIMEOUT).await;

    let repo_dir = repo_dir.canonicalize().unwrap();
    let repo_str = repo_dir.to_str().unwrap();

    // 1. Default off: use_worktree = false
    let chat_normal = engine
        .create_chat_full(repo_str, "mock", "mock", false, None)
        .expect("normal chat");
    {
        let state = engine.lock();
        let chat = state
            .store
            .registry()
            .view()
            .chats
            .into_iter()
            .find(|c| c.id == chat_normal)
            .unwrap();
        assert_eq!(chat.cwd, repo_str);
    }

    // 2. Worktree on: use_worktree = true
    let chat_wt = engine
        .create_chat_full(repo_str, "mock", "mock", true, Some("feat-branch"))
        .expect("worktree chat");
    let wt_cwd = {
        let state = engine.lock();
        let chat = state
            .store
            .registry()
            .view()
            .chats
            .into_iter()
            .find(|c| c.id == chat_wt)
            .unwrap();
        assert_ne!(chat.cwd, repo_str);
        assert!(chat.cwd.contains("worktrees"));
        chat.cwd
    };
    let wt_path = std::path::PathBuf::from(&wt_cwd);
    assert!(wt_path.exists());
    assert!(wt_path.join("code.txt").exists());

    // 3. Removal via rpc set_archived
    let rpc_res = engine.rpc_set_archived(
        "a1",
        &serde_json::json!({
            "chat_id": chat_wt,
            "archived": true,
        }),
    );
    assert!(rpc_res.contains("\"result\":{}"));
    assert!(!wt_path.exists());
}

#[tokio::test]
async fn workspace_file_rpc_via_host() {
    let tmp = Tmp::new("keel-workspace-rpc");
    let clock = Arc::new(ManualClock::new(100));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let (outbound, _rx) = Outbound::pair();

    let space_dir = tmp.path().join("workspace");
    fs::create_dir_all(&space_dir).unwrap();
    let space_dir_str = space_dir.to_str().unwrap().to_string();

    let my_space_id = "space-local-1";
    {
        let state = engine.lock();
        state
            .store
            .registry()
            .put_space(&SpaceRow {
                id: my_space_id.to_string(),
                device_id: DEVICE.to_string(),
                path: space_dir_str.clone(),
                name: "test-space".to_string(),
                git_detected: false,
                checkout_id: "".to_string(),
                repository_id: "".to_string(),
            })
            .unwrap();

        state
            .store
            .registry()
            .put_space(&SpaceRow {
                id: "space-remote-1".to_string(),
                device_id: "other-device".to_string(),
                path: space_dir_str,
                name: "remote-space".to_string(),
                git_detected: false,
                checkout_id: "".to_string(),
                repository_id: "".to_string(),
            })
            .unwrap();
    }

    // 1. Write file to space owned by another device -> NotHost
    let req = RpcRequest {
        id: "w0".to_string(),
        method: "write_workspace_file".to_string(),
        params: json!({
            "space_id": "space-remote-1",
            "rel_path": "hello.txt",
            "content": "remote content",
        }),
    };
    let resp: Value = serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap();
    assert_eq!(resp["error"]["code"], "not_host");

    // 2. Write file to unknown space -> bad_params (space not found)
    let req = RpcRequest {
        id: "w1".to_string(),
        method: "write_workspace_file".to_string(),
        params: json!({
            "space_id": "space-nonexistent",
            "rel_path": "hello.txt",
            "content": "content",
        }),
    };
    let resp: Value = serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap();
    assert_eq!(resp["error"]["code"], "bad_params");

    // 3. Write file successfully to local space
    fs::create_dir_all(space_dir.join("sub")).unwrap();
    let req = RpcRequest {
        id: "w2".to_string(),
        method: "write_workspace_file".to_string(),
        params: json!({
            "space_id": my_space_id,
            "rel_path": "sub/hello.txt",
            "content": "hello world",
        }),
    };
    let resp: Value = serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap();
    assert_eq!(resp["result"]["written"], 11);
    assert_eq!(
        fs::read_to_string(space_dir.join("sub/hello.txt")).unwrap(),
        "hello world"
    );

    // 4. Read workspace file successfully
    let req = RpcRequest {
        id: "r1".to_string(),
        method: "read_workspace_file".to_string(),
        params: json!({
            "space_id": my_space_id,
            "rel_path": "sub/hello.txt",
        }),
    };
    let resp: Value = serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap();
    assert_eq!(resp["result"]["content"], "hello world");

    // 5. Read non-existent file -> path_rejected
    let req = RpcRequest {
        id: "r2".to_string(),
        method: "read_workspace_file".to_string(),
        params: json!({
            "space_id": my_space_id,
            "rel_path": "sub/missing.txt",
        }),
    };
    let resp: Value = serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap();
    assert_eq!(resp["error"]["code"], "path_rejected");

    // 6. Read from space owned by another device -> not_host
    let req = RpcRequest {
        id: "r3".to_string(),
        method: "read_workspace_file".to_string(),
        params: json!({
            "space_id": "space-remote-1",
            "rel_path": "hello.txt",
        }),
    };
    let resp: Value = serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap();
    assert_eq!(resp["error"]["code"], "not_host");
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("port");
    listener.local_addr().expect("addr").port()
}

fn steer(text: &str) -> UserCommand {
    UserCommand::Steer {
        command_id: Uuid::new_v4(),
        message_id: format!("steer-{}", Uuid::new_v4()),
        text: text.to_string(),
    }
}

fn wait_then_done() -> Vec<Step> {
    vec![
        Step::Emit(AgentEvent::Text {
            message_id: "m".to_string(),
            part_id: "p".to_string(),
            delta: "a".to_string(),
            subagent: None,
        }),
        Step::Wait,
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]
}

#[tokio::test]
async fn steer_after_the_child_ended_is_promoted_not_lost() {
    let tmp = Tmp::new("steer-late");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![Step::Emit(AgentEvent::Done {
        status: TurnStatus::Completed {},
    })]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    // Let the child run to its end without applying its Done.
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(harness.runs(), 1);
    assert_eq!(engine.live_runs(), 1);
    assert_eq!(
        engine.queue_command(&id, steer("late")).expect("steer"),
        QueueStatus::Queued
    );
    until(&engine, || harness.runs() == 2).await;
    assert_eq!(harness.initial_text(), "late");
    assert!(harness.observed().is_empty());
}

#[tokio::test]
async fn steer_during_a_live_run_is_delivered_not_queued() {
    let tmp = Tmp::new("steer-live");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(wait_then_done()));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || engine.live_runs() == 1 && harness.runs() == 1).await;
    assert_eq!(
        engine
            .queue_command(&id, steer("hold the next edit"))
            .expect("steer"),
        QueueStatus::Processed
    );
    until(&engine, || {
        harness
            .observed()
            .iter()
            .any(|msg| matches!(msg, ControlMsg::Steer { text } if text == "hold the next edit"))
    })
    .await;
    let queued = engine.lock().store.session(&id).expect("session").view();
    let pending = queued
        .commands
        .iter()
        .any(|cmd| cmd.kind == "steer" && cmd.outcome.as_deref() != Some("processed"));
    assert!(!pending, "a live steer is not left queued");
}

#[tokio::test]
async fn queued_sends_stay_out_of_history_until_their_own_turns_start() {
    let tmp = Tmp::new("queued-sends");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Text {
            message_id: "reused-driver-id".into(),
            part_id: "text".into(),
            delta: "working".into(),
            subagent: None,
        }),
        Step::Wait,
        Step::Emit(AgentEvent::Text {
            message_id: "reused-driver-id".into(),
            part_id: "text".into(),
            delta: " done".into(),
            subagent: None,
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    let subscribe = || {
        let (outbound, rx) = Outbound::pair();
        engine.rpc_subscribe_chat("sub", &json!({ "chat_id": &id }), &outbound);
        rx
    };
    let mut live = subscribe();
    let read_events = |rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>| {
        let mut events = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            let mut wire: Value = serde_json::from_str(&frame).expect("stream frame");
            let event = wire["event"].take();
            if event["path"] == "queued_sends" {
                events.push(event["view"].clone());
            } else if event["view"]["role"] == "user" {
                events.push(event["view"]["parts"][0]["body"].clone());
            } else if event["agent_event"]["type"] == "done" {
                events.push(json!("done"));
            }
        }
        events
    };
    let submit = |text: &str| {
        let wire = engine.rpc_queue("send", &json!({ "chat_id": &id, "command": send(text) }));
        serde_json::from_str::<Value>(&wire).unwrap()["result"]["status"].clone()
    };
    let finish = || {
        // Release the mock's running step without sending another prompt.
        engine.lock().live[&id][0]
            .control
            .send(ControlMsg::Answer { answers: vec![] })
            .unwrap();
    };
    assert_eq!(submit("first"), "processed");
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(submit("second"), "queued");
    assert_eq!(submit("third"), "queued");
    assert_eq!(engine.chat_status(&id).as_deref(), Some("running"));
    assert!(harness.observed().is_empty());
    assert!(
        !engine
            .message_text(&id)
            .iter()
            .any(|text| text == "second" || text == "third")
    );
    assert_eq!(
        read_events(&mut live),
        [
            json!("first"),
            json!({"count": 1, "previews": ["second"]}),
            json!({"count": 2, "previews": ["second", "third"]}),
        ]
    );
    let mut reopened = subscribe();
    assert_eq!(
        read_events(&mut reopened),
        [
            json!("first"),
            json!({"count": 2, "previews": ["second", "third"]})
        ]
    );

    finish();
    until(&engine, || harness.runs() == 2).await;
    assert_eq!(harness.initial_text(), "second");
    assert_eq!(
        read_events(&mut reopened),
        [
            json!("done"),
            json!("second"),
            json!({"count": 1, "previews": ["third"]})
        ]
    );
    finish();
    until(&engine, || harness.runs() == 3).await;
    assert_eq!(harness.initial_text(), "third");
    assert_eq!(
        read_events(&mut reopened),
        [
            json!("done"),
            json!("third"),
            json!({"count": 0, "previews": []})
        ]
    );
    finish();
    until(&engine, || engine.live_runs() == 0).await;
    let expected = [
        "first",
        "working done",
        "second",
        "working done",
        "third",
        "working done",
    ];
    assert_eq!(engine.message_text(&id), expected);
    drop(engine);
    let reopened = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    assert_eq!(reopened.message_text(&id), expected);
}

#[tokio::test]
async fn hidden_approved_plan_reaches_harness_and_replays_after_restart() {
    let tmp = Tmp::new("approved-plan");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![Step::Emit(AgentEvent::Done {
        status: TurnStatus::Completed {},
    })]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    let text = "Implement the approved plan below.\n\n{\"row_id\":\"m#ui-plan\",\"steps\":[{\"title\":\"Edited step\",\"kind\":\"edit\",\"targets\":[\"src/main.rs\"],\"note\":\"Keep the API\"}]}";
    let subscribe = |engine: &Engine| {
        let (outbound, rx) = Outbound::pair();
        engine.rpc_subscribe_chat("sub", &json!({ "chat_id": &id }), &outbound);
        rx
    };
    let read_control = |mut rx: tokio::sync::mpsc::UnboundedReceiver<String>| {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|frame| serde_json::from_str::<Value>(&frame).expect("stream frame"))
            .find_map(|frame| {
                let view = &frame["event"]["view"];
                (view["role"] == "control")
                    .then(|| view["parts"][0]["body"].as_str().unwrap().to_owned())
            })
    };
    let live = subscribe(&engine);
    let mut command = send(text);
    if let UserCommand::Send { shown, .. } = &mut command {
        *shown = false;
    }
    let response = engine.rpc_queue("send", &json!({ "chat_id": &id, "command": command }));
    assert_eq!(
        serde_json::from_str::<Value>(&response).unwrap()["result"]["status"],
        "processed"
    );
    until(&engine, || harness.runs() == 1 && engine.live_runs() == 0).await;
    assert_eq!(harness.initial_text(), text);
    assert_eq!(read_control(live).as_deref(), Some(text));
    drop(engine);
    let reopened = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    assert_eq!(read_control(subscribe(&reopened)).as_deref(), Some(text));
    assert_eq!(harness.runs(), 1, "reopening must not execute again");
}

#[tokio::test]
async fn supervisor_folds_and_flushes_without_manual_polls() {
    let tmp = Tmp::new("supervisor");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(wait_then_done()));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    let supervisor = tokio::spawn(engine.supervise());
    engine.queue_command(&id, send("go")).expect("start");
    clock.set(clock.now_ms() + STREAM_COMMIT_MS + 1);
    let mut folded = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        clock.set(clock.now_ms() + 10);
        if engine.message_text(&id).iter().any(|text| text == "a") {
            folded = true;
            break;
        }
    }
    assert!(folded, "{:?}", engine.message_text(&id));
    supervisor.abort();
}

#[test]
fn recovery_stamps_once_and_skips_live_steers_and_old_commands() {
    let tmp = Tmp::new("recover-once");
    let clock = Arc::new(ManualClock::new(RETAIN_MS + 10_000));
    let now = RETAIN_MS + 10_000;
    let chat_id = "chat-once";
    let crashed = Uuid::new_v4();
    let redirected = Uuid::new_v4();
    let live_steer = Uuid::new_v4();
    let ancient = Uuid::new_v4();
    let mut store = DocsStore::open(tmp.path().join("profile")).expect("store");
    put_chat(&mut store, DEVICE, chat_id, DEVICE, now, false, "idle");
    let doc = store.session(chat_id).expect("session");
    for (id, kind, at) in [
        (crashed, "send", now),
        (live_steer, "steer", now),
        (redirected, "send", now),
        (ancient, "send", 1),
    ] {
        let command = if kind == "send" {
            UserCommand::Send {
                command_id: id,
                message_id: format!("u-{id}"),
                text: "x".into(),
                attachments: Vec::new(),
                shown: true,
                target_bot: None,
                design_refs: Vec::new(),
            }
        } else {
            UserCommand::Steer {
                command_id: id,
                message_id: format!("u-{id}"),
                text: "x".into(),
            }
        };
        doc.append_command(DEVICE, DEVICE, &command, at)
            .expect("command");
        let outcome = if id == redirected { Outcome::Redirected } else { Outcome::Processed };
        doc.set_outcome(DEVICE, id, outcome)
            .expect("outcome");
    }
    store.commit(now).expect("commit");
    let reopen = |store: DocsStore| {
        Engine::open(EngineConfig {
            store,
            device_id: DEVICE.to_string(),
            scope: "local".to_string(),
            clock: clock.clone(),
            harnesses: vec![Arc::new(MockHarness::silent())],
            compaction_bytes: COMPACTION_BYTES,
        })
    };
    let engine = reopen(store);
    assert_eq!(engine.chat_status(chat_id).as_deref(), Some("aborted"));
    let aborts = |engine: &Engine| {
        engine
            .message_text(chat_id)
            .iter()
            .filter(|text| *text == "aborted")
            .count()
    };
    assert_eq!(
        aborts(&engine),
        1,
        "only the crashed send, excluding corrections, live steers and old sends"
    );
    // The user carries on; the chat is idle again.
    engine
        .lock()
        .store
        .registry()
        .set_chat_status(DEVICE, chat_id, keel_proto::ChatStatus::Idle)
        .expect("idle");
    engine.maintenance();
    let profile = engine.profile().to_path_buf();
    drop(engine);
    let engine = reopen(DocsStore::open(&profile).expect("store"));
    assert_eq!(engine.chat_status(chat_id).as_deref(), Some("idle"));
    assert_eq!(aborts(&engine), 1);
}

#[tokio::test]
async fn unknown_chat_is_an_error_and_creates_nothing() {
    let tmp = Tmp::new("unknown");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let (outbound, _rx) = Outbound::pair();
    for (method, params) in [
        ("subscribe_chat", json!({ "chat_id": "nope" })),
        (
            "queue_command",
            json!({ "chat_id": "nope", "command": serde_json::to_value(send("hi")).unwrap() }),
        ),
        (
            "set_chat_options",
            json!({ "chat_id": "nope", "model": "m", "reasoning": "" }),
        ),
    ] {
        let req = RpcRequest {
            id: "x".into(),
            method: method.into(),
            params,
        };
        let resp: Value = serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap();
        assert_eq!(resp["error"]["code"], "unknown_chat", "{method}");
    }
    assert!(engine.chat_ids().is_empty());
}

#[tokio::test]
async fn ensure_session_maps_every_harness() {
    let tmp = Tmp::new("harness-map");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    for name in ["keel", "mock"] {
        let chat_id = format!("remote-{name}");
        {
            let state = engine.lock();
            if state.store.registry().view().spaces.is_empty() {
                state
                    .store
                    .registry()
                    .put_space(&SpaceRow {
                        id: "space".into(),
                        device_id: "other".into(),
                        path: "/x".into(),
                        name: "x".into(),
                        git_detected: false,
                        checkout_id: String::new(),
                        repository_id: String::new(),
                    })
                    .unwrap();
            }
            state
                .store
                .registry()
                .put_chat(&ChatRow {
                    id: chat_id.clone(),
                    sidechat_source: None,
                    automation_source: None,
                    device_id: "other".into(),
                    title: "t".into(),
                    archived: false,
                    cwd: "/x".into(),
                    branch: String::new(),
                    checkout_id: String::new(),
                    space_id: "space".into(),
                    last_seen_at: 1,
                    last_message_preview: String::new(),
                    last_message_at: 1,
                    harness: name.into(),
                    model: "m".into(),
                    reasoning: String::new(),
                    permission: String::new(),
                    plan_mode: false,
                    status: "idle".into(),
                    usage: Default::default(),
                })
                .unwrap();
        }
        let doc = engine.ensure_session(&chat_id).expect("session");
        assert_eq!(doc.view().meta.harness, name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn models_options_and_create_chat_validation() {
    let tmp = Tmp::new("models");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let (outbound, _rx) = Outbound::pair();
    let call = |method: &str, params: Value| -> Value {
        let req = RpcRequest {
            id: "x".into(),
            method: method.into(),
            params,
        };
        serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap()
    };
    let models = call("list_models", json!({ "harness": "mock" }));
    assert_eq!(
        models["result"],
        json!({"models":[{"id":"mock","name":"Mock","reasoning_levels":["off"]}],"default_model":"mock"})
    );
    assert_eq!(
        call("list_models", json!({ "harness": "nope" }))["error"]["code"],
        "bad_params"
    );

    let work = tmp.path().join("work");
    fs::create_dir_all(work.join("sub")).unwrap();
    let space = call("create_space", json!({ "path": work.to_string_lossy() }));
    let space_id = space["result"]["space_id"]
        .as_str()
        .expect("space")
        .to_string();
    let again = call(
        "create_space",
        json!({ "path": work.join("sub/..").to_string_lossy() }),
    );
    assert_eq!(again["result"]["space_id"], space_id.as_str());
    assert_eq!(
        call("create_space", json!({ "path": "relative" }))["error"]["code"],
        "bad_params"
    );

    let bad = |params: Value| call("create_chat", params)["error"]["code"].clone();
    assert_eq!(
        bad(json!({ "space_id": space_id, "harness": "nope", "model": "" })),
        "bad_params"
    );
    assert_eq!(
        bad(json!({ "space_id": space_id, "harness": "retired_driver", "model": "" })),
        "bad_params"
    );
    assert_eq!(
        bad(json!({ "space_id": space_id, "harness": "mock", "model": "bogus" })),
        "bad_params"
    );
    assert_eq!(
        bad(json!({ "space_id": space_id, "harness": "mock", "model": "mock", "cwd": "/tmp" })),
        "bad_params"
    );
    let created = call(
        "create_chat",
        json!({ "space_id": space_id, "harness": "mock", "model": "mock", "reasoning": "off",
                "cwd": work.join("sub").to_string_lossy() }),
    );
    let chat_id = created["result"]["chat_id"]
        .as_str()
        .expect("chat")
        .to_string();
    assert_eq!(
        call(
            "set_chat_options",
            json!({ "chat_id": chat_id, "model": "bogus", "reasoning": "" })
        )["error"]["code"],
        "bad_params"
    );
    assert_eq!(
        call(
            "set_chat_options",
            json!({ "chat_id": chat_id, "model": "mock", "reasoning": "high" })
        ),
        json!({ "id": "x", "result": {} })
    );
    // The registry row the UI restores from carries the same effort.
    assert_eq!(
        engine
            .lock()
            .store
            .registry()
            .view()
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .map(|c| c.reasoning.as_str()),
        Some("high")
    );
    // The next turn's SessionSpec carries the session meta.
    let mut state = engine.lock();
    let doc = state.store.session(&chat_id).expect("session");
    let command = send("go");
    doc.append_command(DEVICE, DEVICE, &command, 5_000).unwrap();
    let view = doc.view().commands[0].clone();
    let start = engine
        .begin_run(&mut state, &chat_id, &view, 5_000)
        .expect("start");
    assert_eq!(start.spec.model.0, "mock");
    assert_eq!(start.spec.reasoning.map(|r| r.0).as_deref(), Some("high"));
    assert!(start.spec.cwd.ends_with("sub"));
    assert_eq!(start.spec.initial_text, "go");
    drop(state);
    // The retired poteto effort: an old client sending it stores the
    // fallback (here the harness default: this model only has "off"), and a
    // session saved on it runs there too, with no preamble.
    call(
        "set_chat_options",
        json!({ "chat_id": chat_id, "model": "mock", "reasoning": "poteto" }),
    );
    assert_eq!(
        engine
            .lock()
            .store
            .registry()
            .view()
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .map(|c| c.reasoning.clone())
            .as_deref(),
        Some("")
    );
    engine.lock().live.remove(&chat_id);
    let mut state = engine.lock();
    let doc = state.store.session(&chat_id).expect("session");
    doc.set_options("mock", "poteto").unwrap();
    let command = send("dig");
    doc.append_command(DEVICE, DEVICE, &command, 6_000).unwrap();
    let view = doc.view().commands.last().unwrap().clone();
    let start = engine
        .begin_run(&mut state, &chat_id, &view, 6_000)
        .expect("start");
    assert_eq!(start.spec.reasoning, None);
    assert_eq!(start.spec.initial_text, "dig");
}

#[tokio::test]
async fn a_space_from_another_device_has_no_files_here() {
    let tmp = Tmp::new("foreign-space");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    {
        let state = engine.lock();
        state
            .store
            .registry()
            .put_space(&SpaceRow {
                id: "theirs".into(),
                device_id: "other".into(),
                path: "/x".into(),
                name: "x".into(),
                git_detected: false,
                checkout_id: String::new(),
                repository_id: String::new(),
            })
            .unwrap();
    }
    let (outbound, _rx) = Outbound::pair();
    for (method, params) in [
        (
            "read_workspace_file",
            json!({ "space_id": "theirs", "rel_path": "a" }),
        ),
        (
            "write_workspace_file",
            json!({ "space_id": "theirs", "rel_path": "a", "content": "x" }),
        ),
    ] {
        let req = RpcRequest {
            id: "r".into(),
            method: method.into(),
            params,
        };
        let resp: Value = serde_json::from_str(&engine.handle(&req, &outbound).unwrap()).unwrap();
        assert_eq!(resp["error"]["code"], "not_host", "{method}");
    }
}

#[tokio::test]
async fn archive_removes_only_engine_worktrees() {
    let tmp = Tmp::new("wt-guard");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    // A user folder that merely has `/worktrees/` in its path.
    let user = tmp.path().join("projects").join("worktrees").join("mine");
    fs::create_dir_all(&user).unwrap();
    fs::write(user.join("keep.txt"), "keep").unwrap();
    let chat_id = engine
        .create_chat(user.to_str().unwrap(), "mock", "mock")
        .expect("chat");
    let reply = engine.rpc_set_archived("a", &json!({ "chat_id": chat_id, "archived": true }));
    assert!(reply.contains("\"result\":{}"), "{reply}");
    assert!(user.join("keep.txt").exists());
}

#[tokio::test]
async fn space_rescan_leaves_worktree_chats_alone() {
    let tmp = Tmp::new("wt-status");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "T"],
        &["config", "user.email", "t@t"],
        &["commit", "--allow-empty", "-m", "init"],
    ] {
        repo::run_git_cmd_sync(&repo_dir, args).expect("git");
    }
    let main_chat = engine
        .create_chat_full(repo_dir.to_str().unwrap(), "mock", "mock", false, None)
        .unwrap();
    let wt_chat = engine
        .create_chat_full(
            repo_dir.to_str().unwrap(),
            "mock",
            "mock",
            true,
            Some("feature"),
        )
        .unwrap();
    let (space_id, wt_before) = {
        let state = engine.lock();
        let view = state.store.registry().view();
        let wt = view.chats.iter().find(|c| c.id == wt_chat).unwrap().clone();
        (wt.space_id.clone(), wt)
    };
    assert_eq!(wt_before.branch, "feature");
    let mut status = repo::scan_git_repo_sync(DEVICE, &repo_dir);
    status.branch = "elsewhere".into();
    engine.apply(super::RunEvent::RepoStatus {
        space_id,
        status,
        captured_at: 6_000,
    });
    let state = engine.lock();
    let view = state.store.registry().view();
    assert_eq!(
        view.chats
            .iter()
            .find(|c| c.id == main_chat)
            .unwrap()
            .branch,
        "elsewhere"
    );
    let wt_after = view.chats.iter().find(|c| c.id == wt_chat).unwrap();
    assert_eq!(wt_after.branch, "feature");
    assert_eq!(wt_after.checkout_id, wt_before.checkout_id);
}

#[tokio::test]
async fn create_chat_on_another_branch_checks_out_or_refuses_when_dirty() {
    let tmp = Tmp::new("branch-checkout");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "T"],
        &["config", "user.email", "t@t"],
        &["config", "commit.gpgsign", "false"],
    ] {
        repo::run_git_cmd_sync(&repo_dir, args).expect("git");
    }
    fs::write(repo_dir.join("a.txt"), "one\n").unwrap();
    repo::run_git_cmd_sync(&repo_dir, &["add", "a.txt"]).unwrap();
    repo::run_git_cmd_sync(&repo_dir, &["commit", "-m", "init"]).unwrap();
    repo::run_git_cmd_sync(&repo_dir, &["branch", "feat"]).unwrap();
    let path = repo_dir.to_str().unwrap();
    let chats = |engine: &Engine| engine.lock().store.registry().view().chats.len();

    // Dirty tree: refused, nothing created, still on main.
    fs::write(repo_dir.join("a.txt"), "changed\n").unwrap();
    let before = chats(&engine);
    let err = engine
        .create_chat_full(path, "mock", "mock", false, Some("feat"))
        .unwrap_err();
    assert!(
        err.to_string().starts_with("Uncommitted changes in repo"),
        "{err}"
    );
    assert_eq!(chats(&engine), before);
    assert_eq!(
        repo::current_head_sync(&repo_dir).unwrap(),
        repo::Head::Branch("main".into())
    );

    // The same branch as checked out needs no switch, dirty or not.
    engine
        .create_chat_full(path, "mock", "mock", false, Some("main"))
        .unwrap();

    // Clean tree: switched, and the chat records the new branch.
    repo::run_git_cmd_sync(&repo_dir, &["checkout", "--", "a.txt"]).unwrap();
    let chat_id = engine
        .create_chat_full(path, "mock", "mock", false, Some("feat"))
        .unwrap();
    assert_eq!(
        repo::current_head_sync(&repo_dir).unwrap(),
        repo::Head::Branch("feat".into())
    );
    let view = engine.lock().store.registry().view();
    assert_eq!(
        view.chats.iter().find(|c| c.id == chat_id).unwrap().branch,
        "feat"
    );
}

#[tokio::test]
async fn chat_checkout_branch_switches_the_chats_checkout_or_refuses_when_dirty() {
    let tmp = Tmp::new("chat-checkout");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "T"],
        &["config", "user.email", "t@t"],
        &["config", "commit.gpgsign", "false"],
    ] {
        repo::run_git_cmd_sync(&repo_dir, args).expect("git");
    }
    fs::write(repo_dir.join("a.txt"), "one\n").unwrap();
    repo::run_git_cmd_sync(&repo_dir, &["add", "a.txt"]).unwrap();
    repo::run_git_cmd_sync(&repo_dir, &["commit", "-m", "init"]).unwrap();
    repo::run_git_cmd_sync(&repo_dir, &["branch", "feat"]).unwrap();
    let chat_id = engine
        .create_chat_full(repo_dir.to_str().unwrap(), "mock", "mock", false, None)
        .unwrap();
    let (outbound, mut rx) = Outbound::pair();
    async fn call(
        engine: &Engine,
        outbound: &Outbound,
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
        method: &str,
        params: Value,
    ) -> Value {
        let request = RpcRequest {
            id: method.into(),
            method: method.into(),
            params,
        };
        let first: Value =
            serde_json::from_str(&engine.handle(&request, outbound).unwrap()).unwrap();
        if first.get("id").is_some() {
            return first;
        }
        let pushed = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        serde_json::from_str(&pushed).unwrap()
    }

    // The listing is this chat's checkout (the card pins `current` first).
    let list = call(
        &engine,
        &outbound,
        &mut rx,
        "chat_branches",
        json!({ "chat_id": chat_id }),
    )
    .await;
    assert_eq!(list["result"]["current"], json!("main"), "{list}");
    assert_eq!(
        list["result"]["branches"],
        json!(["feat", "main"]),
        "{list}"
    );

    // Dirty tree: refused with the guard's message, still on main.
    fs::write(repo_dir.join("a.txt"), "changed\n").unwrap();
    let refused = call(
        &engine,
        &outbound,
        &mut rx,
        "chat_checkout_branch",
        json!({ "chat_id": chat_id, "branch": "feat" }),
    )
    .await;
    let message = refused["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        message.starts_with("Uncommitted changes in repo"),
        "{refused}"
    );
    assert_eq!(
        repo::current_head_sync(&repo_dir).unwrap(),
        repo::Head::Branch("main".into())
    );

    // Clean: switched in place.
    repo::run_git_cmd_sync(&repo_dir, &["checkout", "--", "a.txt"]).unwrap();
    let done = call(
        &engine,
        &outbound,
        &mut rx,
        "chat_checkout_branch",
        json!({ "chat_id": chat_id, "branch": "feat" }),
    )
    .await;
    assert_eq!(done["result"]["branch"], json!("feat"), "{done}");
    assert_eq!(
        repo::current_head_sync(&repo_dir).unwrap(),
        repo::Head::Branch("feat".into())
    );

    // Unknown chats and option-looking names are refused.
    let unknown = call(
        &engine,
        &outbound,
        &mut rx,
        "chat_checkout_branch",
        json!({ "chat_id": "nope", "branch": "main" }),
    )
    .await;
    assert!(unknown.get("error").is_some(), "{unknown}");
    let flag = call(
        &engine,
        &outbound,
        &mut rx,
        "chat_checkout_branch",
        json!({ "chat_id": chat_id, "branch": "--force" }),
    )
    .await;
    assert!(flag.get("error").is_some(), "{flag}");
    assert_eq!(
        repo::current_head_sync(&repo_dir).unwrap(),
        repo::Head::Branch("feat".into())
    );
}

/// Each run streams whatever the test pushes on that run's channel, and the
/// stream closes only when the test drops the sender.
struct Gated {
    runs: Mutex<Vec<tokio::sync::mpsc::UnboundedReceiver<AgentEvent>>>,
    started: AtomicU64,
}

#[async_trait::async_trait]
impl keel_harness::Harness for Gated {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "gated"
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
    async fn models(&self) -> Result<Vec<keel_harness::Model>, keel_harness::HarnessError> {
        Ok(Vec::new())
    }
    async fn reasoning_levels(
        &self,
        _model: &keel_harness::ModelId,
    ) -> Result<Vec<keel_harness::ReasoningLevel>, keel_harness::HarnessError> {
        Ok(Vec::new())
    }
    async fn run(
        &self,
        _spec: keel_harness::SessionSpec,
        _controls: keel_harness::RunControls,
    ) -> Result<
        std::pin::Pin<
            Box<dyn futures::Stream<Item = Result<AgentEvent, keel_harness::HarnessError>> + Send>,
        >,
        keel_harness::HarnessError,
    > {
        let rx = self.runs.lock().expect("runs").remove(0);
        self.started.fetch_add(1, Ordering::SeqCst);
        Ok(Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (Ok(event), rx))
        })))
    }
}

#[tokio::test]
async fn late_close_of_a_finished_run_does_not_abort_the_next_one() {
    let tmp = Tmp::new("late-close");
    let clock = Arc::new(ManualClock::new(5_000));
    let (tx1, rx1) = tokio::sync::mpsc::unbounded_channel();
    let (tx2, rx2) = tokio::sync::mpsc::unbounded_channel();
    let harness = Arc::new(Gated {
        runs: Mutex::new(vec![rx1, rx2]),
        started: AtomicU64::new(0),
    });
    let store = DocsStore::open(tmp.path().join("profile")).expect("store");
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock: clock.clone(),
        harnesses: vec![harness.clone()],
        compaction_bytes: COMPACTION_BYTES,
    });
    let id = chat(&engine);
    let done = || AgentEvent::Done {
        status: TurnStatus::Completed {},
    };

    engine.queue_command(&id, send("one")).expect("first");
    until(&engine, || harness.started.load(Ordering::SeqCst) == 1).await;
    tx1.send(done()).expect("done 1");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;

    // Run 1 finished but its stream is still open. Run 2 starts.
    engine.queue_command(&id, send("two")).expect("second");
    until(&engine, || harness.started.load(Ordering::SeqCst) == 2).await;
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("running")
    })
    .await;

    // Run 1's stream closes now. Run 2 must stay live.
    drop(tx1);
    for _ in 0..5 {
        engine.drive().await;
    }
    assert_eq!(engine.chat_status(&id).as_deref(), Some("running"));

    tx2.send(AgentEvent::Text {
        message_id: "m2".to_string(),
        part_id: "p".to_string(),
        delta: "second reply".to_string(),
        subagent: None,
    })
    .expect("text 2");
    tx2.send(done()).expect("done 2");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
}

#[tokio::test]
async fn each_turn_gets_its_own_assistant_message_when_the_driver_reuses_ids() {
    let tmp = Tmp::new("turn-ids");
    let clock = Arc::new(ManualClock::new(5_000));
    // The echo mock answers "ok" under message id "m" on every run.
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    for (n, text) in ["one", "two"].into_iter().enumerate() {
        engine.queue_command(&id, send(text)).expect("send");
        until(&engine, || harness.runs() == n + 1).await;
        until(&engine, || {
            engine.chat_status(&id).as_deref() == Some("idle")
        })
        .await;
        clock.set(5_000 + 1_000 * (n as i64 + 1));
        engine.drive().await;
    }
    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let replies: Vec<&str> = view
        .messages
        .iter()
        .filter(|message| message.role == "assistant")
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(replies, vec!["ok", "ok"]);
}

#[tokio::test]
async fn a_failed_tool_is_stored_as_error() {
    let tmp = Tmp::new("tool-error");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::ToolStarted {
            tool_id: "t1".to_string(),
            name: "bash".to_string(),
            input_bytes: 3,
            detail: String::new(),
            label: String::new(),
            subagent: None,
            kind: None,
        }),
        Step::Emit(AgentEvent::ToolFinished {
            tool_id: "t1".to_string(),
            summary: "exit 1".to_string(),
            output_bytes: 6,
            is_error: true,
            images: Vec::new(),
            output_tail: String::new(),
            subagent: None,
            diff: None,
            duration_ms: None,
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("send");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let tool = view
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            PartView::Tool(row) if row.tool_id == "t1" => Some(row.clone()),
            _ => None,
        })
        .expect("tool part");
    assert_eq!(
        (
            tool.name.as_str(),
            tool.state.as_str(),
            tool.summary.as_str()
        ),
        ("bash", "error", "exit 1")
    );
}

/// Kind, a streamed tail, a diff and a harness duration survive a finish.
/// A tool still running when the turn is interrupted is `cancelled`.
/// A generic later kind does not replace a specific one.
#[tokio::test]
async fn trace_fields_survive_finish_and_a_stop_cancels_the_open_tool() {
    let tmp = Tmp::new("tool-trace");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::ToolStarted {
            tool_id: "t-run".to_string(),
            name: "bash".to_string(),
            input_bytes: 4,
            detail: "pnpm test".to_string(),
            label: String::new(),
            subagent: None,
            kind: Some("execute".to_string()),
        }),
        Step::Emit(AgentEvent::ToolProgress {
            tool_id: "t-run".to_string(),
            output_tail: "hi\n".to_string(),
            subagent: None,
            kind: Some("other".to_string()),
        }),
        Step::Emit(AgentEvent::ToolFinished {
            tool_id: "t-run".to_string(),
            summary: "ok".to_string(),
            output_bytes: 3,
            is_error: false,
            images: Vec::new(),
            output_tail: String::new(),
            subagent: None,
            diff: Some(keel_proto::ToolDiff {
                path: "src/lib.rs".to_string(),
                old_text: Some("a".to_string()),
                new_text: "b".to_string(),
            }),
            duration_ms: Some(1_500),
        }),
        Step::Emit(AgentEvent::ToolStarted {
            tool_id: "t-live".to_string(),
            name: "list_dir".to_string(),
            input_bytes: 1,
            detail: "src".to_string(),
            label: String::new(),
            subagent: None,
            kind: None,
        }),
        Step::Emit(AgentEvent::ToolProgress {
            tool_id: "t-live".to_string(),
            output_tail: String::new(),
            subagent: None,
            kind: Some("search".to_string()),
        }),
        Step::Emit(AgentEvent::Plan {
            message_id: "codex-turn".to_string(),
            entries: vec![
                keel_proto::PlanEntry {
                    content: "one".to_string(),
                    status: "completed".to_string(),
                    priority: None,
                },
                keel_proto::PlanEntry {
                    content: "two".to_string(),
                    status: "pending".to_string(),
                    priority: Some("high".to_string()),
                },
            ],
            subagent: None,
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Interrupted {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("send");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let tool = |tool_id: &str| {
        view.messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .find_map(|part| match part {
                PartView::Tool(row) if row.tool_id == tool_id => Some(row.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {tool_id}"))
    };
    let ran = tool("t-run");
    assert_eq!(ran.kind, "execute");
    assert_eq!(ran.state, "done");
    assert_eq!(ran.detail, "pnpm test");
    assert_eq!(ran.output_tail, "hi\n");
    assert_eq!(ran.started_ms, Some(3_500));
    assert_eq!(ran.ended_ms, Some(5_000));
    let diff: Value = serde_json::from_str(&ran.diff).expect("diff json");
    assert_eq!(diff["path"], "src/lib.rs");
    assert_eq!(diff["old_text"], "a");
    assert_eq!(diff["new_text"], "b");
    let live = tool("t-live");
    assert_eq!(live.state, "cancelled");
    assert_eq!(live.kind, "search");
    assert_eq!(live.started_ms, Some(5_000));
    assert_eq!(live.ended_ms, Some(5_000));
    assert_eq!(live.summary, "");
    let plan = view
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            PartView::Plan { entries } => Some(entries.clone()),
            _ => None,
        })
        .expect("plan");
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].content, "one");
    assert_eq!(plan[0].status, "completed");
    assert_eq!(plan[1].priority.as_deref(), Some("high"));
    let message = view
        .messages
        .iter()
        .find(|message| {
            message
                .parts
                .iter()
                .any(|part| matches!(part, PartView::Tool(row) if row.tool_id == "t-run"))
        })
        .expect("assistant");
    let json = super::message_json(message, std::path::Path::new("/nonexistent"));
    let part = json["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["tool_id"] == "t-run")
        .unwrap();
    assert_eq!(part["kind"], "tool");
    assert_eq!(part["tool_kind"], "execute");
    assert_eq!(part["output_tail"], "hi\n");
    assert_eq!(part["diff"]["new_text"], "b");
    assert!(
        json["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|part| part["kind"] == "plan")
    );
}

/// A screenshot tool's `data:` image is written to disk and the doc keeps
/// only its path, which `message_json` hands the transcript.
#[tokio::test]
async fn a_tool_image_is_saved_and_stored_as_a_path() {
    use base64::Engine as _;
    let tmp = Tmp::new("tool-image");
    let clock = Arc::new(ManualClock::new(5_000));
    let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG shot");
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::ToolStarted {
            tool_id: "s1".to_string(),
            name: "mcp__keel_browser__browser_screenshot".to_string(),
            input_bytes: 2,
            detail: String::new(),
            label: String::new(),
            subagent: None,
            kind: None,
        }),
        Step::Emit(AgentEvent::ToolFinished {
            tool_id: "s1".to_string(),
            summary: "{\"url\": \"https://google.com\"}".to_string(),
            output_bytes: 9,
            is_error: false,
            images: vec![format!("data:image/png;base64,{png}")],
            output_tail: String::new(),
            subagent: None,
            diff: None,
            duration_ms: None,
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("shot")).expect("send");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let message = view
        .messages
        .iter()
        .find(|m| {
            m.parts
                .iter()
                .any(|p| matches!(p, PartView::Tool(row) if row.tool_id == "s1"))
        })
        .expect("tool message");
    let row = message
        .parts
        .iter()
        .find_map(|p| match p {
            PartView::Tool(row) if row.tool_id == "s1" => Some(row.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(row.images.len(), 1, "{row:?}");
    let path = std::path::Path::new(&row.images[0]);
    assert!(
        path.is_absolute() && path.components().any(|c| c.as_os_str() == "screenshots"),
        "{path:?}"
    );
    assert_eq!(std::fs::read(path).unwrap(), b"\x89PNG shot");
    let json = super::message_json(message, std::path::Path::new("/nonexistent"));
    let tool = json["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "tool")
        .unwrap();
    assert_eq!(tool["images"][0], row.images[0].as_str());
    assert!(
        !state
            .store
            .session(&id)
            .unwrap()
            .deep_json()
            .to_string()
            .contains(&png)
    );
}

#[test]
fn message_json_carries_parts_for_every_push() {
    let message = keel_doc::MessageView {
        id: "m".to_string(),
        role: "assistant".to_string(),
        bot_id: None,
        created_at: 1,
        parts: vec![
            PartView::Text {
                id: "p".to_string(),
                body: "hi".to_string(),
            },
            PartView::Tool(ToolRow {
                tool_id: "t".to_string(),
                name: "bash".to_string(),
                state: "error".to_string(),
                summary: "boom".to_string(),
                input_bytes: 0,
                output_bytes: 0,
                detail: String::new(),
                images: vec!["/s/1.png".to_string()],
                ..ToolRow::default()
            }),
        ],
        text: "hi".to_string(),
        attachments: Vec::new(),
    };
    let json = super::message_json(&message, std::path::Path::new("/nonexistent"));
    assert_eq!(json["parts"][0]["kind"], "text");
    assert_eq!(json["parts"][0]["body"], "hi");
    assert_eq!(json["parts"][1]["name"], "bash");
    assert_eq!(json["parts"][1]["state"], "error");
    assert_eq!(json["parts"][1]["images"][0], "/s/1.png");
    // Not repeated at the top level: the parts are the one copy.
    assert!(
        json.get("text").is_none()
            && json.get("tools").is_none()
            && json.get("reasoning").is_none()
    );
}

#[tokio::test]
async fn attached_image_reaches_the_harness_and_the_user_message() {
    let tmp = Tmp::new("attach");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    let source = tmp.path().join("shot.png");
    image::RgbImage::from_pixel(3, 2, image::Rgb([12, 34, 56])).save(&source).expect("png");
    let attachment = crate::attachments::attach_file(&tmp.path().join("profile"), &source, None)
        .expect("attach");

    engine
        .queue_command(
            &id,
            UserCommand::Send {
                command_id: Uuid::new_v4(),
                message_id: "u-img".to_string(),
                text: "what is this".to_string(),
                attachments: vec![attachment.clone()],
                shown: true,
                target_bot: None,
                design_refs: Vec::new(),
            },
        )
        .expect("send");
    until(&engine, || harness.runs() == 1).await;
    let files = harness.attachments();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].mime, "image/png");
    assert_eq!(
        fs::read(&files[0].path).expect("stored"),
        fs::read(&source).expect("source")
    );

    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let message = view
        .messages
        .iter()
        .find(|m| m.id == "u-img")
        .expect("user message");
    assert_eq!(message.attachments, vec![attachment]);
    let json = super::message_json(message, &tmp.path().join("profile"));
    assert!(
        json["attachments"][0]["path"]
            .as_str()
            .is_some_and(|p| p.ends_with(&message.attachments[0].id))
    );
}

#[test]
fn topic_title_names_a_chat_from_its_first_message() {
    assert_eq!(
        super::topic_title(
            "can you search for the latest news on finance and banks in america today"
        )
        .as_deref(),
        Some("Search for the latest news on finance and banks…")
    );
    assert_eq!(
        super::topic_title("  \n## Fix the login bug?\nmore").as_deref(),
        Some("Fix the login bug")
    );
    assert_eq!(
        super::topic_title("Hey, please refactor auth").as_deref(),
        Some("Refactor auth")
    );
    assert_eq!(super::topic_title("Yoooo").as_deref(), Some("Yoooo"));
    assert_eq!(super::topic_title("   ").as_deref(), None);
}

#[test]
fn clean_title_keeps_just_the_title() {
    assert_eq!(
        super::clean_title("Latest US Bank News\n").as_deref(),
        Some("Latest US Bank News")
    );
    assert_eq!(
        super::clean_title("Sure!\n\n**Title: \"US Banking News Today.\"**").as_deref(),
        Some("US Banking News Today")
    );
    assert_eq!(super::clean_title("   \n").as_deref(), None);
    assert_eq!(super::clean_title(&"word ".repeat(30)).as_deref(), None);
}

struct SuggestionHarness(Arc<MockHarness>);

#[async_trait::async_trait]
impl keel_harness::Harness for SuggestionHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Suggestion fixture"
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
    fn one_shot_args(&self, _: &keel_harness::ModelId, _: &str) -> Option<Vec<String>> {
        Some(Vec::new())
    }
    async fn models(&self) -> Result<Vec<keel_harness::Model>, keel_harness::HarnessError> {
        self.0.models().await
    }
    async fn reasoning_levels(
        &self,
        model: &keel_harness::ModelId,
    ) -> Result<Vec<keel_harness::ReasoningLevel>, keel_harness::HarnessError> {
        self.0.reasoning_levels(model).await
    }
    async fn one_shot(
        &self,
        model: &keel_harness::ModelId,
        prompt: &str,
    ) -> Result<String, keel_harness::HarnessError> {
        if model.0 != "mock" {
            return Err(keel_harness::HarnessError::Failed("wrong model".into()));
        }
        let Some((_, recent)) = prompt.split_once("Recent messages, oldest first: ") else {
            return Ok("Cache expiry".into());
        };
        let messages: Value = serde_json::from_str(recent).unwrap();
        // Echo the latest message as the model's answer to exercise the RPC's
        // context selection and output validation through its public interface.
        Ok(messages.as_array().unwrap().last().unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string())
    }
    async fn run(
        &self,
        spec: keel_harness::SessionSpec,
        controls: keel_harness::RunControls,
    ) -> Result<
        std::pin::Pin<
            Box<dyn futures::Stream<Item = Result<AgentEvent, keel_harness::HarnessError>> + Send>,
        >,
        keel_harness::HarnessError,
    > {
        self.0.run(spec, controls).await
    }
}

#[tokio::test]
async fn prompt_suggestion_uses_current_chat_without_changing_its_session() {
    let tmp = Tmp::new("suggestion");
    let harness = Arc::new(MockHarness::silent());
    let engine = Engine::open(EngineConfig {
        store: DocsStore::open(tmp.path().join("profile")).unwrap(),
        device_id: DEVICE.into(),
        scope: "local".into(),
        clock: Arc::new(ManualClock::new(5000)),
        harnesses: vec![Arc::new(SuggestionHarness(harness.clone()))],
        compaction_bytes: COMPACTION_BYTES,
    });
    let chat_id = chat(&engine);
    let other = chat(&engine);
    let other_doc = engine.ensure_session(&other).unwrap();
    other_doc.append_message("other", "assistant", 1).unwrap();
    other_doc
        .append_text("other", "text", "Wrong chat")
        .unwrap();
    let (outbound, mut rx) = Outbound::pair();
    let request = RpcRequest {
        id: "suggest".into(),
        method: "suggest_prompt".into(),
        params: json!({ "chat_id": chat_id }),
    };
    let empty: Value = serde_json::from_str(&engine.handle(&request, &outbound).unwrap()).unwrap();
    assert_eq!(empty["result"], json!({ "suggestion": null }));
    let doc = engine.ensure_session(&chat_id).unwrap();
    doc.append_message("user", "user", 1).unwrap();
    doc.append_text("user", "text", "Implement cache expiry.")
        .unwrap();
    for (index, (answer, expected)) in [
        (
            "\"Test the cache expiry at 61 seconds.\"\n",
            Some("Test the cache expiry at 61 seconds."),
        ),
        ("NONE", None),
        ("First suggestion\nSecond suggestion", None),
        ("", None),
    ]
    .into_iter()
    .enumerate()
    {
        let message = format!("assistant-{index}");
        doc.append_message(&message, "assistant", 2 + index as i64)
            .unwrap();
        doc.append_text(&message, "text", answer).unwrap();
        let before = doc.view();
        assert_eq!(engine.handle(&request, &outbound).as_deref(), Some("{}"));
        let reply: Value = serde_json::from_str(
            &tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            reply,
            json!({ "id": "suggest", "result": { "suggestion": expected } })
        );
        assert_eq!(doc.view(), before);
        assert_eq!(engine.live_runs(), 0);
    }
    engine
        .queue_command(&chat_id, send("Keep working"))
        .unwrap();
    let busy: Value = serde_json::from_str(&engine.handle(&request, &outbound).unwrap()).unwrap();
    assert_eq!(busy["result"], json!({ "suggestion": null }));
    let unknown = RpcRequest {
        params: json!({ "chat_id": "missing" }),
        ..request
    };
    let error: Value = serde_json::from_str(&engine.handle(&unknown, &outbound).unwrap()).unwrap();
    assert_eq!(error["error"]["code"], "unknown_chat");
}

#[test]
fn screenshot_sweep_removes_only_expired_files_and_empty_dirs() {
    let tmp = Tmp::new("shot-sweep");
    let root = tmp.path().join("screenshots");
    fs::create_dir_all(root.join("chat-a")).unwrap();
    fs::create_dir_all(root.join("chat-b")).unwrap();
    for file in [
        "loose.png",
        "chat-a/one.png",
        "chat-a/two.png",
        "chat-b/three.png",
    ] {
        fs::write(root.join(file), b"png").unwrap();
    }
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    // Fresh files stay.
    assert_eq!(super::delete_older_tree(&root, now, crate::RETAIN_MS), 0);
    assert!(root.join("chat-a/one.png").exists());
    // A month later every file is past retention; the emptied dirs go too.
    let later = now + crate::RETAIN_MS + 60_000;
    assert_eq!(super::delete_older_tree(&root, later, crate::RETAIN_MS), 4);
    assert!(!root.join("chat-a").exists() && !root.join("chat-b").exists());
    assert!(root.exists(), "the screenshots root itself is kept");
    // A missing root is a no-op.
    assert_eq!(
        super::delete_older_tree(&root.join("nope"), later, crate::RETAIN_MS),
        0
    );
}

#[test]
fn block_on_timeout_works_from_every_context() {
    let quick = || async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        7
    };
    assert_eq!(
        super::block_on_timeout(quick(), Duration::from_secs(2)),
        Some(7)
    );
    let slow = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        1
    };
    assert_eq!(
        super::block_on_timeout(slow, Duration::from_millis(20)),
        None
    );
    let current = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert_eq!(
        current.block_on(async { super::block_on_timeout(quick(), Duration::from_secs(2)) }),
        Some(7)
    );
    let multi = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let got = multi.block_on(async {
        tokio::spawn(async move { super::block_on_timeout(quick(), Duration::from_secs(2)) })
            .await
            .unwrap()
    });
    assert_eq!(got, Some(7));
    // A borrowed future still works (the helper thread is scoped).
    let text = String::from("borrowed");
    assert_eq!(
        super::block_on_timeout(async { text.len() }, Duration::from_secs(1)),
        Some(8)
    );
}

fn sub_started(id: &str) -> Step {
    Step::Emit(AgentEvent::SubagentStarted {
        tool_id: format!("batch-{id}"),
        subagent_id: id.into(),
        name: "explorer".into(),
        description: "inspect fixture".into(),
    })
}

#[tokio::test]
async fn stop_and_parent_completion_are_scoped_to_the_owning_subagent_run() {
    let tmp = Tmp::new("subagent-owner");
    let clock = Arc::new(ManualClock::new(6_000));
    let script = |id: &str| {
        vec![
            sub_started(id),
            sub_started("duplicate-legacy-id"),
            Step::Wait,
            Step::Emit(AgentEvent::Done {
                status: TurnStatus::Completed {},
            }),
        ]
    };
    let harness = Arc::new(
        MockHarness::script(vec![Step::Wait])
            .with_bot_script("scout", script("child-scout"))
            .with_bot_script("rivet", script("child-rivet")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bots(
        &tmp.path().join("profile"),
        &[("scout", "Scout", None), ("rivet", "Rivet", None)],
    );
    engine
        .queue_command(&chat, send("@Scout @Rivet go"))
        .unwrap();
    until(&engine, || {
        engine.lock().live[&chat]
            .iter()
            .map(|r| r.open_children.len())
            .sum::<usize>()
            == 4
    })
    .await;
    let stop = |id: &str| {
        engine
            .queue_command(
                &chat,
                UserCommand::StopSubagent {
                    command_id: Uuid::new_v4(),
                    subagent_id: id.into(),
                },
            )
            .unwrap()
    };
    assert_eq!(stop("duplicate-legacy-id"), QueueStatus::Rejected);
    assert!(harness.observed().is_empty());
    assert_eq!(stop("child-scout"), QueueStatus::Processed);
    until(&engine, || engine.live_runs() == 1).await;
    let child_status = |id: &str| {
        engine
            .lock()
            .store
            .session(&chat)
            .unwrap()
            .view()
            .subagents
            .into_iter()
            .find(|row| row.id == id)
            .unwrap()
            .status
    };
    assert_eq!(child_status("child-scout"), "interrupted");
    assert_eq!(child_status("child-rivet"), "running");
    assert_eq!(stop("duplicate-legacy-id"), QueueStatus::Rejected);
    assert_eq!(stop("child-scout"), QueueStatus::Rejected);
    assert_eq!(stop("child-rivet"), QueueStatus::Processed);
    until(&engine, || engine.live_runs() == 0).await;
    assert_eq!(harness.observed().len(), 2);
    assert_eq!(child_status("child-rivet"), "interrupted");
}

const COLD_CHILD: &str = "sa-00000000000000000000000000000001";
const COLD_ACK: &str = "sa-00000000000000000000000000000002";
const COLD_REJECT: &str = "sa-00000000000000000000000000000003";

fn recovery_start(j: &mut Journal, child: &str) {
    let Step::Emit(event) = sub_started(child) else {
        unreachable!()
    };
    j.append_event(5_001, &event).unwrap();
    assert_eq!(j.pending(), 0);
}

fn recovery_text(j: &mut Journal, child: &str, part: &str, text: &str) {
    j.append_event(
        5_002,
        &AgentEvent::Text {
            message_id: format!("run:{child}:projected"),
            part_id: part.into(),
            delta: text.into(),
            subagent: Some(SubagentRef::new(child)),
        },
    )
    .unwrap();
}

#[test]
fn recovery_before_first_snapshot_restores_owned_children_and_never_reissues_work() {
    let tmp = Tmp::new("cold-child");
    let profile = tmp.path().join("profile");
    let chat = "pre-snapshot";
    let harness = Arc::new(MockHarness::silent());
    let clock = Arc::new(ManualClock::new(9_000));
    let mut store = DocsStore::open(&profile).unwrap();
    put_chat(&mut store, DEVICE, chat, DEVICE, 5_000, false, "idle");
    store
        .session(chat)
        .unwrap()
        .append_message("user", "user", 5_000)
        .unwrap();
    store.commit(5_000).unwrap();
    drop(store);
    let path = super::journal::journal_path(&profile, chat, "run");
    let mut j =
        Journal::create_attributed(&path, &Uuid::new_v4().to_string(), 5_000, Some("scout"))
            .unwrap();
    j.append_event(
        5_000,
        &AgentEvent::Text {
            message_id: "run:intro".into(),
            part_id: "body".into(),
            delta: "Parent context".into(),
            subagent: None,
        },
    )
    .unwrap();
    for id in [COLD_CHILD, COLD_ACK] {
        recovery_start(&mut j, id);
        recovery_text(&mut j, id, "body", "WAITING_RECOVERY");
    }
    j.append_event(
        5_003,
        &AgentEvent::ToolStarted {
            tool_id: "unconfirmed".into(),
            name: "write".into(),
            input_bytes: 1,
            detail: "raw input deliberately not restored".into(),
            label: String::new(),
            kind: None,
            subagent: Some(SubagentRef::new(COLD_CHILD)),
        },
    )
    .unwrap();
    j.append_event(
        5_004,
        &AgentEvent::SubagentDone {
            subagent_id: COLD_ACK.into(),
            status: TurnStatus::Completed {},
        },
    )
    .unwrap();
    j.append_event(
        5_005,
        &AgentEvent::SubagentRejected {
            subagent_id: COLD_REJECT.into(),
            tool_id: "batch".into(),
            description: "Other task".into(),
            reason: "Unavailable".into(),
        },
    )
    .unwrap();
    assert_eq!(j.pending(), 0);
    // Even when the parent terminal is durable, a different child without a
    // receipt must not inherit that success.
    j.append_event(
        5_006,
        &AgentEvent::Done {
            status: TurnStatus::Completed {},
        },
    )
    .unwrap();
    drop(j);
    for _ in 0..2 {
        let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
        let doc = engine.ensure_session(chat).unwrap();
        let view = doc.view();
        assert_eq!(view.subagents.len(), 3);
        let status = |id: &str| {
            view.subagents
                .iter()
                .find(|s| s.id == id)
                .unwrap()
                .status
                .as_str()
        };
        assert_eq!(status(COLD_CHILD), "interrupted");
        assert_eq!(status(COLD_ACK), "done");
        assert_eq!(status(COLD_REJECT), "not_started");
        assert_eq!(view.messages.len(), 2);
        let parent = &view.messages[1];
        assert_eq!(parent.id, "run:intro");
        assert_eq!(parent.bot_id.as_deref(), Some("scout"));
        assert_eq!(
            parent
                .parts
                .iter()
                .filter(|p| matches!(p, PartView::Subagent { .. }))
                .count(),
            3
        );
        for id in [COLD_ACK, COLD_CHILD] {
            let parts = doc.sub_parts(id).unwrap();
            assert_eq!(
                parts
                    .iter()
                    .filter_map(|p| match p {
                        PartView::Text { body, .. } => Some(body.as_str()),
                        _ => None,
                    })
                    .collect::<String>(),
                "WAITING_RECOVERY"
            );
        }
        assert!(doc.sub_parts(COLD_CHILD).unwrap().iter().any(|p| matches!(p, PartView::Tool(row)
            if row.tool_id == "unconfirmed" && row.state != "done" && row.summary.contains("effect is unknown") && row.detail.is_empty())));
        assert!(doc.sub_parts(COLD_REJECT).unwrap().is_empty());
        assert_eq!(harness.runs(), 0);
    }
}

#[test]
fn recovery_matches_snapshot_utf8_prefix_and_fails_closed_on_ambiguous_owners() {
    let tmp = Tmp::new("cut-child");
    let profile = tmp.path().join("profile");
    let chat = "torn-snapshot";
    let harness = Arc::new(MockHarness::silent());
    let clock = Arc::new(ManualClock::new(9_000));
    let mut store = DocsStore::open(&profile).unwrap();
    put_chat(&mut store, DEVICE, chat, DEVICE, 5_000, false, "running");
    let doc = store.session(chat).unwrap();
    doc.append_message("a-run", "assistant", 5_000).unwrap();
    doc.append_message("a-other", "assistant", 5_000).unwrap();
    for (id, parent) in [(COLD_CHILD, "a-run"), (COLD_ACK, "a-other")] {
        doc.ensure_subagent(id, 5_001).unwrap();
        doc.upsert_subagent_part(
            parent,
            &keel_doc::SubagentRow {
                subagent_id: id.into(),
                name: "worker".into(),
                state: "running".into(),
                summary: String::new(),
            },
        )
        .unwrap();
    }
    doc.append_sub_text(COLD_CHILD, "body", "A雪").unwrap();
    doc.append_sub_text(COLD_CHILD, "edited", "already persisted")
        .unwrap();
    store.commit(5_001).unwrap();
    drop(store);
    let path = super::journal::journal_path(&profile, chat, "run");
    let mut j = Journal::create(&path, &Uuid::new_v4().to_string(), 5_000).unwrap();
    for id in [COLD_CHILD, COLD_ACK, "sa-001", COLD_REJECT] {
        recovery_start(&mut j, id);
    }
    recovery_text(&mut j, COLD_CHILD, "body", "A");
    recovery_text(&mut j, COLD_CHILD, "body", "雪☀");
    recovery_text(&mut j, COLD_CHILD, "body", "台");
    recovery_text(&mut j, COLD_CHILD, "edited", "different");
    recovery_text(&mut j, COLD_CHILD, "edited", "tail");
    drop(j);
    let mut j = Journal::create(
        &super::journal::journal_path(&profile, chat, "second"),
        &Uuid::new_v4().to_string(),
        5_000,
    )
    .unwrap();
    recovery_start(&mut j, COLD_REJECT);
    drop(j);
    File::options()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(br#"{"seq":"#)
        .unwrap();
    for _ in 0..2 {
        let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
        let doc = engine.ensure_session(chat).unwrap();
        let view = doc.view();
        assert_eq!(
            view.subagents.len(),
            2,
            "missing legacy ID and duplicate modern ID are not reconstructed"
        );
        assert_eq!(
            view.subagents
                .iter()
                .find(|s| s.id == COLD_ACK)
                .unwrap()
                .status,
            "running",
            "foreign inline indicator untouched"
        );
        assert_eq!(
            view.subagents
                .iter()
                .find(|s| s.id == COLD_CHILD)
                .unwrap()
                .status,
            "interrupted"
        );
        let parts = doc.sub_parts(COLD_CHILD).unwrap();
        assert!(
            parts.iter().any(
                |p| matches!(p, PartView::Text { id, body } if id == "body" && body == "A雪☀台")
            )
        );
        assert!(parts.iter().any(|p| matches!(p, PartView::Text { id, body } if id == "edited" && body == "already persisted")));
        assert_eq!(harness.runs(), 0);
        assert!(
            !replay(&path).unwrap().ambiguous_history,
            "sealed torn tail remains a valid prefix"
        );
    }
}

#[test]
fn recovery_rejects_interior_holes_and_duplicate_sequences() {
    let tmp = Tmp::new("corrupt-child");
    for (i, bad) in ["not-json", r#"{"seq":2,"kind":"start"}"#]
        .iter()
        .enumerate()
    {
        let path = tmp.path().join(format!("journal{i}.jsonl"));
        let mut j = Journal::create(&path, "command", 100).unwrap();
        recovery_start(&mut j, COLD_CHILD);
        drop(j);
        let mut file = File::options().append(true).open(&path).unwrap();
        writeln!(file, "{bad}").unwrap();
        writeln!(file, r#"{{"seq":3,"kind":"event","event":{{"type":"done","status":{{"type":"completed"}}}}}}"#).unwrap();
        assert!(replay(&path).unwrap().ambiguous_history);
    }
}

#[test]
fn recovery_reconciles_only_witnessed_subagent_owners_without_replaying_work() {
    let tmp = Tmp::new("child-recover");
    let clock = Arc::new(ManualClock::new(8_000));
    let chat = "chat-ledger";
    let mut store = DocsStore::open(tmp.path().join("profile")).unwrap();
    put_chat(&mut store, DEVICE, chat, DEVICE, 5_000, false, "running");
    let doc = store.session(chat).unwrap();
    let harness = Arc::new(MockHarness::silent());
    for (run, children) in [
        (
            "first",
            vec![("ack", true), ("cut", false), ("ambiguous", false)],
        ),
        ("second", vec![("ambiguous", true)]),
    ] {
        let path = super::journal::journal_path(&tmp.path().join("profile"), chat, run);
        let mut journal = Journal::create(&path, &Uuid::new_v4().to_string(), 5_000).unwrap();
        let message = format!("a-{run}");
        doc.append_message(&message, "assistant", 5_000).unwrap();
        for (child, done) in children {
            let Step::Emit(ev) = sub_started(child) else {
                unreachable!()
            };
            journal.append_event(5_001, &ev).unwrap();
            assert_eq!(journal.pending(), 0, "admission must be durable before projection");
            doc.ensure_subagent(child, 5_001).unwrap();
            doc.upsert_subagent_part(
                &message,
                &keel_doc::SubagentRow {
                    subagent_id: child.into(),
                    name: "worker".into(),
                    state: "running".into(),
                    summary: String::new(),
                },
            )
            .unwrap();
            if done {
                journal
                    .append_event(
                        5_002,
                        &AgentEvent::SubagentDone {
                            subagent_id: child.into(),
                            status: TurnStatus::Completed {},
                        },
                    )
                    .unwrap();
                assert_eq!(journal.pending(), 0, "terminal receipt must be durable before projection");
            } else {
                doc.upsert_sub_tool(
                    child,
                    &keel_doc::ToolRow {
                        tool_id: "pending".into(),
                        name: "write".into(),
                        state: "running".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            }
        }
    }
    store.commit(5_003).unwrap();
    drop(store);
    for _ in 0..2 {
        let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
        let doc = engine.ensure_session(chat).unwrap();
        let child_status = |id: &str| {
            doc.view()
                .subagents
                .into_iter()
                .find(|r| r.id == id)
                .unwrap()
                .status
        };
        assert_eq!(child_status("ack"), "done");
        assert_eq!(child_status("cut"), "interrupted");
        assert_eq!(
            child_status("ambiguous"),
            "running",
            "never guess between legacy owners"
        );
        assert!(
            doc.sub_parts("cut")
                .unwrap()
                .iter()
                .any(|p| matches!(p, keel_doc::PartView::Tool(r)
            if r.summary.contains("effect is unknown") && r.state != "done"))
        );
        assert_eq!(harness.runs(), 0);
        engine.lock().store.commit(8_000).unwrap();
    }
}

/// A refused assignment stays visible without acquiring a live-worker slot.
#[tokio::test]
async fn mixed_admission_keeps_a_not_started_receipt_and_never_routes_stop_to_it() {
    let tmp = Tmp::new("mixed-admission");
    let clock = Arc::new(ManualClock::new(6_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::SubagentRejected {
            tool_id: "batch-good".into(), subagent_id: "refused".into(),
            description: "Check alternate model".into(), reason: "Unsupported model".into(),
        }),
        sub_started("good"),
        Step::Wait,
        Step::Emit(AgentEvent::SubagentDone { subagent_id: "good".into(), status: TurnStatus::Completed {} }),
        Step::Emit(AgentEvent::Done { status: TurnStatus::Completed {} }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    engine.queue_command(&chat, send("delegate both")).unwrap();
    until(&engine, || {
        engine.lock().live.get(&chat).is_some_and(|runs| runs.iter().any(|r| r.open_children.contains("good")))
    }).await;
    assert_eq!(engine.queue_command(&chat, UserCommand::StopSubagent {
        command_id: Uuid::new_v4(), subagent_id: "refused".into(),
    }).unwrap(), QueueStatus::Rejected);
    assert!(harness.observed().is_empty());
    {
        let state = engine.lock();
        let doc = state.store.session(&chat).unwrap();
        let view = doc.view();
        let row = view.subagents.iter().find(|s| s.id == "refused").unwrap();
        assert_eq!(row.status, "not_started");
        assert_eq!(row.parent_tool_id, "batch-good");
        assert_eq!(row.description, "Check alternate model");
        assert_eq!(row.last_summary, "Unsupported model");
        assert_eq!(row.ended_at, Some(row.created_at));
        assert_eq!((row.turns, row.input_tokens, row.output_tokens), (0, 0, 0));
        assert!(doc.sub_parts("refused").unwrap().is_empty());
        assert_eq!(view.messages.iter().flat_map(|m| &m.parts).filter(|p| matches!(p,
            PartView::Subagent { subagent_id, state, summary, .. }
                if subagent_id == "refused" && state == "not_started" && summary == "Unsupported model"
        )).count(), 1);
        assert!(state.live[&chat].iter().all(|r| !r.open_children.contains("refused")));
    }
    // Release the fixture's control gate and prove the sibling can finish normally.
    engine.queue_command(&chat, UserCommand::StopSubagent {
        command_id: Uuid::new_v4(), subagent_id: "good".into(),
    }).unwrap();
    until(&engine, || engine.live_runs() == 0).await;
    let state = engine.lock();
    let view = state.store.session(&chat).unwrap().view();
    assert!(view.subagents.iter().any(|s| s.id == "refused" && s.status == "not_started"));
    assert!(view.subagents.iter().any(|s| s.id == "good" && s.status == "done"));
}

/// A full subagent turn: the spawn, the child's text, thinking and tools, and
/// the child's end all land in the subagent's own record and transcript, and
/// the parent transcript gets only the indicator row.
#[tokio::test]
async fn subagent_traffic_lands_in_its_own_record_and_indicator() {
    let tmp = Tmp::new("subagent");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::SubagentStarted {
            tool_id: "task-1".to_string(),
            subagent_id: "sub-1".to_string(),
            name: "explorer".to_string(),
            description: "look around".to_string(),
        }),
        Step::Emit(AgentEvent::Text {
            message_id: "sm".to_string(),
            part_id: "sp".to_string(),
            delta: "hello ".to_string(),
            subagent: Some(SubagentRef::new("sub-1")),
        }),
        Step::Emit(AgentEvent::Text {
            message_id: "sm".to_string(),
            part_id: "sp".to_string(),
            delta: "world".to_string(),
            subagent: Some(SubagentRef::new("sub-1")),
        }),
        Step::Emit(AgentEvent::ToolStarted {
            tool_id: "t9".to_string(),
            name: "bash".to_string(),
            input_bytes: 3,
            detail: String::new(),
            label: String::new(),
            subagent: Some(SubagentRef::new("sub-1")),
            kind: None,
        }),
        Step::Emit(AgentEvent::ToolFinished {
            tool_id: "t9".to_string(),
            summary: "exit 0".to_string(),
            output_bytes: 12,
            is_error: false,
            images: Vec::new(),
            output_tail: String::new(),
            subagent: Some(SubagentRef::new("sub-1")),
            diff: None,
            duration_ms: None,
        }),
        Step::Emit(AgentEvent::SubagentDone {
            subagent_id: "sub-1".to_string(),
            status: TurnStatus::Completed {},
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;

    let state = engine.lock();
    let doc = state.store.session(&id).expect("session");
    let view = doc.view();

    // The subagent record: running through done, with its spawn tool and name.
    assert_eq!(view.subagents.len(), 1);
    let sub = &view.subagents[0];
    assert_eq!(sub.id, "sub-1");
    assert_eq!(sub.name, "explorer");
    assert_eq!(sub.parent_tool_id, "task-1");
    assert_eq!(sub.status, "done");
    assert!(sub.ended_at.is_some());

    // Its own transcript: the folded text and the finished tool.
    let parts = doc.sub_parts("sub-1").expect("sub parts");
    let text = parts
        .iter()
        .filter_map(|part| match part {
            PartView::Text { body, .. } => Some(body.clone()),
            _ => None,
        })
        .collect::<String>();
    assert_eq!(text, "hello world");
    assert!(parts.iter().any(|part| matches!(
        part,
        PartView::Tool(row) if row.tool_id == "t9" && row.name == "bash" && row.state == "done"
    )));

    // The parent transcript: one indicator row, no child text.
    let indicator = view
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            PartView::Subagent {
                subagent_id, state, ..
            } => Some((subagent_id.clone(), state.clone())),
            _ => None,
        });
    assert_eq!(indicator, Some(("sub-1".to_string(), "done".to_string())));
    let parent_text = view
        .messages
        .iter()
        .filter(|message| message.role == "assistant")
        .map(|message| message.text.clone())
        .collect::<String>();
    assert!(
        !parent_text.contains("hello world"),
        "child text leaked into the parent"
    );
}

/// A driver that never ends its subagent (an async spawn): the turn's end
/// ends it, in its record and in the parent's indicator row.
#[tokio::test]
async fn turn_end_closes_open_subagents() {
    let tmp = Tmp::new("subagent-sweep");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::SubagentStarted {
            tool_id: "task-1".to_string(),
            subagent_id: "sub-1".to_string(),
            name: "explorer".to_string(),
            description: String::new(),
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;

    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    assert_eq!(view.subagents[0].status, "interrupted");
    let row = view
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .find_map(|part| match part {
            PartView::Subagent { state, .. } => Some(state.clone()),
            _ => None,
        });
    assert_eq!(row.as_deref(), Some("interrupted"));
}

/// Suggestions read as the user's own words: em dashes become commas.
#[test]
fn suggestion_drops_em_dashes() {
    assert_eq!(
        super::clean_suggestion("a — add GPU-failure fallback").as_deref(),
        Some("a, add GPU-failure fallback")
    );
    assert_eq!(
        super::clean_suggestion("fix it—now").as_deref(),
        Some("fix it, now")
    );
    assert_eq!(super::clean_suggestion(" — ").as_deref(), None);
    assert_eq!(super::clean_suggestion("\"NONE\"").as_deref(), None);
}

/// The suggestion prompt keeps the latest reply's ending (where its question
/// or offer is) and the chat's first ask, however long the chat.
#[test]
fn suggestion_prompt_keeps_the_reply_ending_and_the_goal() {
    let msg = |role: &str, text: String| {
        Arc::new(keel_doc::MessageView {
            id: String::new(),
            role: role.into(),
            bot_id: None,
            created_at: 0,
            parts: Vec::new(),
            text,
            attachments: Vec::new(),
        })
    };
    let mut messages = vec![msg("user", "Build a diff viewer for the files pane".into())];
    for i in 0..10 {
        messages.push(msg("user", format!("step {i}")));
        messages.push(msg("assistant", format!("done {i}")));
    }
    messages.push(msg(
        "assistant",
        format!("{}Want me to add syntax colors next?", "x".repeat(5000)),
    ));
    let prompt = super::suggestion_prompt(&messages, "idle");
    assert!(prompt.contains("Want me to add syntax colors next?"));
    assert!(prompt.contains("Build a diff viewer for the files pane"));
    assert!(
        !prompt.contains("step 0"),
        "old turns beyond the window drop out"
    );
    assert_eq!(super::clip_ends("abcdef", 2, 2), "ab\n[…]\nef");
    assert_eq!(super::clip_ends("abc", 2, 2), "abc");
}

/// A finished show_chart call stores the chart on that message. The reply
/// text alone does not: there is no second model guessing after the turn.
#[tokio::test]
async fn a_ui_tool_call_stores_the_chart_on_its_message() {
    let tmp = Tmp::new("genui-earlier");
    let clock = Arc::new(ManualClock::new(5_000));
    let text = |message_id: &str, delta: &str| {
        Step::Emit(AgentEvent::Text {
            message_id: message_id.into(),
            part_id: "p".into(),
            delta: delta.into(),
            subagent: None,
        })
    };
    let spec = r#"{"component":"chart","kind":"bar","x":"crate","labels":["ui","engine"],"series":[{"name":"before (s)","values":[41.2,33.5]}]}"#;
    let harness = Arc::new(MockHarness::script(vec![
        text("m1", "Build times by crate."),
        Step::Emit(AgentEvent::ToolStarted {
            tool_id: "t1".into(),
            name: "mcp__keel-ui__show_chart".into(),
            input_bytes: 10,
            detail: String::new(),
            label: String::new(),
            subagent: None,
            kind: None,
        }),
        Step::Emit(AgentEvent::ToolFinished {
            tool_id: "t1".into(),
            summary: "chart".into(),
            output_bytes: spec.len() as u64,
            is_error: false,
            images: Vec::new(),
            output_tail: spec.into(),
            subagent: None,
            diff: None,
            duration_ms: None,
        }),
        text("m2", "Done."),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    let ui_on = |message_id: &str| {
        let state = engine.lock();
        let view = state.store.session(&id).expect("session").view();
        view.messages
            .iter()
            .filter(|m| m.id.ends_with(&format!(":{message_id}")))
            .flat_map(|m| m.parts.clone())
            .filter_map(|p| match p {
                PartView::Ui { id, .. } => Some(id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ui_on("m1"), ["chart"]);
    assert!(ui_on("m2").is_empty());
}

#[tokio::test]
async fn teammate_charts_coexist_while_main_keeps_single_card_updates() {
    for tagged in [false, true] {
        let tmp = Tmp::new("chart-ownership");
        let clock = Arc::new(ManualClock::new(5000));
        let harness = Arc::new(MockHarness::script(vec![Step::Wait]).with_all_permissions());
        let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
        let id = chat(&engine);
        write_bot(&tmp.path().join("profile"), "scout", "Scout");
        let cmd = if tagged { send_to("report", "scout") } else { send("report") };
        engine.queue_command(&id, cmd).unwrap();
        until(&engine, || harness.runs() == 1).await;
        let mut state = engine.lock();
        let run = state.live[&id][0].run_id.clone();
        let message = engine.assistant_message(&mut state, &id, &run, 5000);
        for label in ["cost", "time"] {
            let card = json!({"component":"chart","kind":"bar","labels":[label],"series":[{"name":"sample","values":[3]}]});
            engine.store_ui_card(&state, &id, &run, &message, &card).unwrap();
        }
        let view = state.store.session(&id).unwrap().view();
        let count = view.messages.iter().flat_map(|m| &m.parts)
            .filter(|part| matches!(part, PartView::Ui { .. })).count();
        assert_eq!(count, if tagged { 2 } else { 1 });
        if tagged {
            let roster = engine.bots();
            let context = super::chat_context_block(&view, "bot:reviewer", "", &roster, false);
            assert!(context.contains("cost") && context.contains("time"));
            assert!(!super::chat_context_block(&view, "main", "", &roster, false).contains("Shared result"));
        }
    }
}

#[tokio::test]
async fn files_card_only_persists_successful_edits_from_this_run() {
    let tmp = Tmp::new("genui-file-edits");
    let clock = Arc::new(ManualClock::new(5_000));
    let root = tmp.path().canonicalize().unwrap();
    let card = json!({
        "component": "files", "root": root,
        "files": [
            {"path":"already-dirty.rs","status":"M"},
            {"path":"failed.rs","status":"M"},
            {"path":"edited.rs","status":"M","added":42}
        ]
    });
    let mut steps = Vec::new();
    for (id, name, is_error) in [
        ("failed.rs", "edit", true),
        ("edited.rs", "edit", false),
        ("card", "mcp__keel-ui__show_files", false),
    ] {
        steps.push(Step::Emit(AgentEvent::ToolStarted {
            tool_id: id.into(),
            name: name.into(),
            input_bytes: 0,
            detail: String::new(),
            label: String::new(),
            subagent: None,
            kind: None,
        }));
        steps.push(Step::Emit(AgentEvent::ToolFinished {
            tool_id: id.into(),
            summary: String::new(),
            output_bytes: 0,
            is_error,
            images: Vec::new(),
            subagent: None,
            duration_ms: None,
            output_tail: if id == "card" {
                card.to_string()
            } else {
                String::new()
            },
            diff: (name == "edit").then(|| keel_proto::ToolDiff {
                path: id.into(),
                old_text: Some("one".into()),
                new_text: "two".into(),
            }),
        }));
    }
    steps.push(Step::Emit(AgentEvent::Done {
        status: TurnStatus::Completed {},
    }));
    let harness = Arc::new(MockHarness::script(steps));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = engine
        .create_chat(root.to_str().unwrap(), "mock", "mock")
        .unwrap();
    engine.queue_command(&id, send("go")).unwrap();
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    let state = engine.lock();
    let view = state.store.session(&id).unwrap().view();
    let stored = view
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .find_map(|part| match part {
            PartView::Ui { id, spec } if id == "files" => {
                Some(serde_json::from_str::<Value>(spec).unwrap())
            }
            _ => None,
        })
        .expect("files card");
    assert_eq!(
        stored["files"],
        json!([{"path":"edited.rs","status":"M","added":1,"removed":1}])
    );
}

#[tokio::test]
async fn composition_persists_only_a_valid_successful_native_composition_result() {
    let tmp = Tmp::new("genui-composition");
    let clock = Arc::new(ManualClock::new(5_000));
    let mut steps = Vec::new();
    for (tool_id, name, is_error, kind, title) in [
        ("t0", "mcp__keel-ui__show_chart", false, "text", "Wrong tool"),
        ("t1", "mcp__keel-ui__show_composition", true, "text", "Tool failed"),
        ("t2", "mcp__keel-ui__show_composition", false, "unsupported", "Invalid leaf"),
        ("t3", "mcp__keel-ui__show_composition", false, "text", "Review the outcome"),
    ] {
        let spec = serde_json::json!({
            "component": "composition",
            "version": 1,
            "root": {"kind": "stack", "children": [
                {"kind": kind, "role": "heading", "text": title},
                {"kind": "text", "role": "body", "text": "One linked answer."}
            ]}
        }).to_string();
        steps.push(Step::Emit(AgentEvent::ToolStarted {
            tool_id: tool_id.into(), name: name.into(), input_bytes: 0,
            detail: String::new(), label: String::new(), subagent: None, kind: None,
        }));
        steps.push(Step::Emit(AgentEvent::ToolFinished {
            tool_id: tool_id.into(), summary: "Fixture".into(), output_bytes: spec.len() as u64,
            is_error, images: Vec::new(), output_tail: spec, subagent: None,
            diff: None, duration_ms: None,
        }));
    }
    steps.push(Step::Emit(AgentEvent::Done { status: TurnStatus::Completed {} }));
    let harness = Arc::new(MockHarness::script(steps));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || engine.chat_status(&id).as_deref() == Some("idle")).await;
    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let cards: Vec<_> = view.messages.iter().flat_map(|m| &m.parts)
        .filter_map(|p| match p { PartView::Ui { id, spec } => Some((id, spec)), _ => None })
        .collect();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].0, "composition");
    let spec: serde_json::Value = serde_json::from_str(cards[0].1).unwrap();
    assert_eq!(spec["root"]["children"][0]["text"], "Review the outcome");
}

#[tokio::test]
async fn decision_brief_persists_only_a_valid_successful_native_brief_result() {
    let tmp = Tmp::new("genui-decision-brief");
    let clock = Arc::new(ManualClock::new(5_000));
    let mut steps = Vec::new();
    for (tool_id, name, is_error, cell_id, takeaway) in [
        ("t3", "mcp__keel-ui__show_decision_brief", false, "b", "Hold: keyboard focus failed."),
        ("t0", "mcp__keel-ui__show_chart", false, "b", "Wrong tool"),
        ("t1", "mcp__keel-ui__show_decision_brief", true, "b", "Failed tool"),
        ("t2", "mcp__keel-ui__show_decision_brief", false, "foreign", "Wrong candidate"),
    ] {
        let spec = serde_json::json!({
            "component": "decision_brief",
            "version": 1,
            "decision": "hold",
            "takeaway": takeaway,
            "candidates": [{"id":"a","label":"Baseline"}, {"id":"b","label":"Candidate"}],
            "metrics": [{"label":"Build time","cells":[
                {"candidate_id":"a","value":"92 s"},
                {"candidate_id":cell_id,"value":"61 s"}
            ]}],
            "blockers": [{"candidate_id":"b","description":"Keyboard focus failed."}],
            "unknowns": []
        }).to_string();
        steps.push(Step::Emit(AgentEvent::ToolStarted {
            tool_id: tool_id.into(), name: name.into(), input_bytes: 0,
            detail: String::new(), label: String::new(), subagent: None, kind: None,
        }));
        steps.push(Step::Emit(AgentEvent::ToolFinished {
            tool_id: tool_id.into(), summary: "Fixture".into(), output_bytes: spec.len() as u64,
            is_error, images: Vec::new(), output_tail: spec, subagent: None,
            diff: None, duration_ms: None,
        }));
    }
    steps.push(Step::Emit(AgentEvent::Done { status: TurnStatus::Completed {} }));
    let harness = Arc::new(MockHarness::script(steps));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || engine.chat_status(&id).as_deref() == Some("idle")).await;
    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let cards: Vec<_> = view.messages.iter().flat_map(|m| &m.parts)
        .filter_map(|p| match p { PartView::Ui { id, spec } => Some((id, spec)), _ => None })
        .collect();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].0, "decision_brief");
    let spec: serde_json::Value = serde_json::from_str(cards[0].1).unwrap();
    assert_eq!(spec["takeaway"], "Hold: keyboard focus failed.");
}

#[tokio::test]
async fn a_ui_tool_call_stores_the_plan_on_its_message() {
    let tmp = Tmp::new("genui-plan");
    let clock = Arc::new(ManualClock::new(5_000));
    let spec = r#"{"component":"plan","title":"Ship plan mode","summary":"Add the card.","steps":[{"title":"Read the composer","kind":"read","targets":["crates/ui/src/view/composer_view.rs"]}],"footer":"composer"}"#;
    let harness = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::ToolStarted {
            tool_id: "t1".into(),
            name: "show_plan".into(),
            input_bytes: 10,
            detail: String::new(),
            label: String::new(),
            subagent: None,
            kind: None,
        }),
        Step::Emit(AgentEvent::ToolFinished {
            tool_id: "t1".into(),
            summary: "plan".into(),
            output_bytes: spec.len() as u64,
            is_error: false,
            images: Vec::new(),
            output_tail: spec.into(),
            subagent: None,
            diff: None,
            duration_ms: None,
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.set_chat_plan_mode(&id, true).expect("plan");
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    assert!(harness.plan_mode());
    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let spec = view
        .messages
        .iter()
        .flat_map(|m| m.parts.clone())
        .find_map(|p| match p {
            PartView::Ui { id, spec } if id == "plan" => Some(spec),
            _ => None,
        })
        .expect("plan part");
    assert!(spec.contains("Ship plan mode"));
    let chat = state
        .store
        .registry()
        .view()
        .chats
        .into_iter()
        .find(|c| c.id == id)
        .unwrap();
    assert!(chat.plan_mode);
    assert!(chat.permission.is_empty());
}

#[tokio::test]
async fn text_with_the_same_part_id_stays_in_its_own_message() {
    let tmp = Tmp::new("fold-per-message");
    let clock = Arc::new(ManualClock::new(5_000));
    let text = |message_id: &str, delta: &str| {
        Step::Emit(AgentEvent::Text {
            message_id: message_id.into(),
            part_id: "text-0".into(),
            delta: delta.into(),
            subagent: None,
        })
    };
    let harness = Arc::new(MockHarness::script(vec![
        text("m1", "first"),
        text("m2", "second"),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let id = chat(&engine);
    engine.queue_command(&id, send("go")).expect("start");
    until(&engine, || {
        engine.chat_status(&id).as_deref() == Some("idle")
    })
    .await;
    let state = engine.lock();
    let view = state.store.session(&id).expect("session").view();
    let texts: Vec<&str> = view
        .messages
        .iter()
        .filter(|m| m.role == "assistant")
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(texts, ["first", "second"]);
}

#[test]
fn keel_stays_default_with_optional_external_harnesses() {
    let ids: Vec<&str> = super::cli_harnesses()
        .iter()
        .map(|h| super::harness_name(h.id()))
        .collect();
    assert_eq!(
        ids,
        ["keel", "acp_factory", "acp_antigravity", "acp_claude"]
    );
    assert_eq!(super::cli_harnesses()[0].display_name(), "Keel");
}

#[test]
fn harness_ids_round_trip_and_old_ones_are_gone() {
    use HarnessId::*;
    for id in [Mock, Keel, AcpFactory, AcpAntigravity, AcpClaude] {
        let name = super::harness_name(id);
        assert_eq!(super::parse_harness(name), Some(id), "{name}");
        assert_eq!(serde_json::to_value(id).unwrap(), json!(name));
        assert_eq!(
            serde_json::from_value::<HarnessId>(json!(name)).unwrap(),
            id
        );
    }
    for old in [
        "retired_driver",
        "claude_code",
        "codex",
        "grok",
        "command_code",
        "antigravity",
    ] {
        assert_eq!(super::parse_harness(old), None, "{old}");
    }
}

#[test]
fn boot_preserves_chats_of_unavailable_harnesses() {
    let tmp = Tmp::new("drop-old");
    let clock = Arc::new(ManualClock::new(5_000));
    let mut store = DocsStore::open(tmp.path().join("profile")).expect("store");
    put_chat(&mut store, DEVICE, "c-keep", DEVICE, 5_000, false, "idle");
    put_chat(&mut store, DEVICE, "c-old", DEVICE, 5_000, false, "idle");
    let mut row = store
        .registry()
        .view()
        .chats
        .into_iter()
        .find(|c| c.id == "c-old")
        .expect("row");
    row.harness = "codex".to_string();
    store.registry().put_chat(&row).expect("codex row");
    store.commit(5_000).expect("commit");
    drop(store);
    let engine = Engine::open(EngineConfig {
        store: DocsStore::open(tmp.path().join("profile")).expect("reopen"),
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![Arc::new(MockHarness::echo())],
        compaction_bytes: COMPACTION_BYTES,
    });
    let ids: Vec<String> = engine
        .lock()
        .store
        .registry()
        .view()
        .chats
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(ids, ["c-keep", "c-old"]);
}

// A real child process needs an elapsed-time budget, not only task yields.
async fn until_acp(engine: &Engine, mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready() {
            engine.drive().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("external fixture did not reach the expected state");
}

#[tokio::test]
async fn acp_teammate_keeps_dm_shared_and_main_sessions_separate() {
    let tmp = Tmp::new("acp-teammate");
    let exe = tmp.path().join("team-acp");
    fs::write(&exe, r##"#!/bin/sh
while IFS= read -r frame; do
  printf '%s\n' "$frame" >> wire.jsonl
  id=$(printf '%s\n' "$frame" | /usr/bin/sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$frame" in
    *'"method":"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"method":"session/new"'*) result=$(printf '{"sessionId":"team-%s"}' "$$") ;;
    *'"method":"session/prompt"'*'"text":"ask"'*)
      prompt_id="$id"
      printf '{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{"sessionId":"team-%s","toolCall":{"toolCallId":"check","title":"Inspect"},"options":[{"optionId":"once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny once"}]}}\n' "$$"
      continue ;;
    *'"id":99'*'"optionId":"deny"'*) id="$prompt_id"; result='{"stopReason":"end_turn"}' ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"team-%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"READY"}}}}\n' "$$"
      result='{"stopReason":"end_turn"}' ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"##).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let native = Arc::new(MockHarness::script(text_reply("n", "native reply")));
    let engine = Engine::open(EngineConfig {
        store: DocsStore::open(tmp.path().join("profile")).unwrap(),
        device_id: DEVICE.into(),
        scope: "local".into(),
        clock: Arc::new(ManualClock::new(5_000)),
        harnesses: vec![
            native.clone(),
            Arc::new(keel_harness::AcpHarness::new(
                keel_harness::AcpProvider::Claude,
                Some(exe),
            )),
        ],
        compaction_bytes: COMPACTION_BYTES,
    });
    let create = |name: &str, harness: &str| -> Value {
        let result = engine.rpc_bots_create(
            "create",
            &json!({
                "name": name, "harness": harness, "system_prompt":"Review carefully",
                "anti_jobs":["Never publish"]
            }),
        );
        serde_json::from_str::<Value>(&result).unwrap()["result"].clone()
    };
    let scout = create("Scout", "acp_claude");
    let dm = scout["chat_id"].as_str().unwrap();
    let bot = scout["bot_id"].as_str().unwrap();
    let rivet = create("Rivet", "mock");
    let shared = engine.create_scratch_chat("acp_claude", "").unwrap();
    let local = engine.create_scratch_chat("mock", "mock").unwrap();
    let wire = |id: &str| {
        let cwd = engine.ensure_session(id).unwrap().view().meta.cwd;
        fs::read_to_string(Path::new(&cwd).join("wire.jsonl")).unwrap()
    };
    for (id, command) in [
        (dm, send("private request")),
        (&shared, send("main request")),
        (&shared, send("@Scout @Rivet review this")),
        (&shared, send("summarize")),
        (&local, send_to("ask", bot)),
    ] {
        assert_eq!(
            engine.queue_command(id, command).unwrap(),
            QueueStatus::Processed
        );
        until_acp(&engine, || {
            engine.live_runs() == 0 || engine.chat_status(id).as_deref() == Some("awaiting_input")
        })
        .await;
    }
    assert_eq!(native.bot().as_deref(), rivet["bot_id"].as_str());
    assert!(wire(dm).contains("Never publish"));
    let frames = wire(&shared);
    assert!(!frames.contains("private request"));
    assert!(frames.contains("Review carefully"));
    assert!(frames.contains("Rivet: native reply"));
    assert_eq!(frames.matches("\"method\":\"session/new\"").count(), 2);
    let view = engine.ensure_session(&shared).unwrap().view();
    assert!(
        view.messages
            .iter()
            .any(|m| m.bot_id.as_deref() == Some(bot) && m.text == "READY")
    );
    let question = engine.lock().live[&local][0].asked[0].id.clone();
    assert!(question.contains(":acp-permission:"));
    let answer = |value: &str| UserCommand::Answer {
        command_id: Uuid::new_v4(),
        question_id: question.clone(),
        answers: vec![UserInputAnswer {
            question_id: question.clone(),
            kind: QuestionKind::Select,
            value: value.into(),
        }],
    };
    assert_eq!(
        engine.queue_command(&local, answer("always")).unwrap(),
        QueueStatus::Rejected
    );
    assert_eq!(
        engine.queue_command(&local, answer("deny")).unwrap(),
        QueueStatus::Processed
    );
    until_acp(&engine, || engine.live_runs() == 0).await;
    assert!(wire(&local).contains("\"optionId\":\"deny\""));
    assert!(engine.lock().store.acp_binding(&local).unwrap().is_none());
    let rejected = engine.rpc_bots_ensure_chat(
        "reset",
        &json!({
            "id":bot, "reset":true, "harness":"acp_factory"
        }),
    );
    assert!(rejected.contains("error"));
    assert!(engine.chat_ids().contains(&dm.to_owned()));
    // The creator starts native, switches in place, and retains its DM.
    let creator: Value = serde_json::from_str(&engine.rpc_bots_ensure_chat(
        "creator", &json!({"id":"dr-keelee", "harness":"mock"}),
    )).unwrap();
    let creator_dm = creator["result"]["chat_id"].as_str().unwrap();
    let doc = engine.ensure_session(creator_dm).unwrap();
    doc.append_message("prior", "user", 1).unwrap();
    doc.append_text("prior", "body", "local history").unwrap();
    assert!(engine.set_bot_agent(&local, "acp_claude", "agent-default").is_err());
    assert!(engine.set_bot_agent(creator_dm, "acp_claude", "unknown-model").is_err());
    assert_eq!(doc.view().meta.harness, "mock");
    let settings_path = crate::compute_data_dir(&engine.inner.profile).join("ui-settings.json");
    let mut prefs = keel_proto::UiSettings::default();
    prefs.auto_approve_external_chats = true;
    prefs.write_to(&settings_path).unwrap();
    assert_eq!(engine.initial_bot_permission("acp_claude"), "ask");
    prefs.auto_approve_external_teammates = true;
    prefs.write_to(&settings_path).unwrap();
    let permission = |id: &str| {
        engine.lock().store.registry().view().chats.into_iter()
            .find(|row| row.id == id).unwrap().permission
    };
    assert_eq!(permission(dm), "ask");
    let new_dm = create("Relay", "acp_claude");
    assert_eq!(permission(new_dm["chat_id"].as_str().unwrap()), "full_access");
    assert_eq!(
        engine.set_bot_agent(creator_dm, "acp_claude", "agent-default").unwrap(),
        "full_access"
    );
    assert_eq!(permission(creator_dm), "full_access");
    assert_eq!(doc.view().meta.harness, "acp_claude");
    engine.queue_command(creator_dm, send("hello")).unwrap();
    assert!(engine.set_bot_agent(creator_dm, "mock", "mock").is_err());
    until_acp(&engine, || engine.live_runs() == 0).await;
    assert!(wire(creator_dm).contains("keel-team"));
    assert!(wire(creator_dm).contains("create_bot"));
    assert!(!wire(dm).contains("keel-team"));
    assert!(!wire(creator_dm).contains("local history"));
    engine.set_bot_agent(creator_dm, "mock", "mock").unwrap();
    assert_eq!(doc.view().meta.harness, "mock");
    assert_eq!(doc.view().messages[0].text, "local history");
    assert_eq!(engine.bots().by_chat_id(creator_dm).unwrap().id, "dr-keelee");
    engine.shutdown();
}

#[tokio::test]
async fn acp_engine_round_trip_keeps_session_and_scopes_permission() {
    async fn call(engine: &Engine, method: &str, params: Value) -> Value {
        let (outbound, mut rx) = Outbound::pair();
        let request = RpcRequest {
            id: method.into(),
            method: method.into(),
            params,
        };
        let mut reply = engine.handle(&request, &outbound).unwrap();
        if reply == "{}" {
            reply = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
        }
        serde_json::from_str(&reply).unwrap()
    }
    let tmp = Tmp::new("acp-engine");
    let exe = tmp.path().join("fake-acp");
    fs::write(&exe, r##"#!/bin/sh
printf '%s\n' start >> "${0%/*}/peer-starts"
[ ! -e "${0%/*}/peer-offline" ] || exit 1
model=paper/base
effort=low
options() {
  printf '[{"type":"select","category":"model","id":"chosen-model","currentValue":"%s","options":[{"value":"paper/base","name":"Paper Base"},{"value":"paper/pro","name":"Paper Pro"},{"value":"paper/other","name":"Paper Other"}]},{"type":"select","category":"thought_level","id":"chosen-effort","currentValue":"%s","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]' "$model" "$effort"
}
while IFS= read -r frame; do
  printf '%s\n' "$frame" >> wire.jsonl
  id=$(printf '%s\n' "$frame" | /usr/bin/sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$frame" in
    *'"method":"initialize"'*)
      images=true
      [ ! -e text-only ] || images=false
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":%s}}}}\n' "$id" "$images" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fixture-session","configOptions":%s}}\n' "$id" "$(options)" ;;
    *'"method":"session/load"'*)
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"REPLAY-NOT-A-NEW-TURN"}}}}'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":%s}}\n' "$id" "$(options)" ;;
    *'"method":"session/set_config_option"'*)
      case "$frame" in
        *'"configId":"chosen-model"'*'"value":"paper/pro"'*) model=paper/pro ;;
        *'"configId":"chosen-model"'*'"value":"paper/base"'*) model=paper/base ;;
        *'"configId":"chosen-model"'*'"value":"paper/other"'*) model=paper/other ;;
        *'"configId":"chosen-effort"'*'"value":"high"'*) effort=high ;;
      esac
      printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":%s}}\n' "$id" "$(options)" ;;
    *'"method":"session/prompt"'*'"text":"ask"'*)
      prompt_id="$id"
      printf '%s\n' '{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{"sessionId":"fixture-session","toolCall":{"toolCallId":"check-1","title":"Inspect fixture","rawInput":{"path":"note.txt"}},"options":[{"optionId":"once","kind":"allow_once","name":"Allow once"},{"optionId":"always","kind":"allow_always","name":"Allow always"},{"optionId":"deny","kind":"reject_once","name":"Deny once"}]}}' ;;
    *'"method":"session/prompt"'*)
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"READY"}}}}'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
    *'"id":99'*'"optionId":"deny"'*|*'"id":99'*'"optionId":"once"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$prompt_id" ;;
    *'"method":"session/cancel"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"cancelled"}}\n' "$prompt_id" ;;
  esac
done
"##).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let workspace = tmp.path().join("work");
    fs::create_dir(&workspace).unwrap();
    let open = || {
        Engine::open(EngineConfig {
            store: DocsStore::open(tmp.path().join("profile")).unwrap(),
            device_id: DEVICE.into(),
            scope: "local".into(),
            clock: Arc::new(ManualClock::new(5_000)),
            harnesses: vec![Arc::new(keel_harness::AcpHarness::new(
                keel_harness::AcpProvider::Claude,
                Some(exe.clone()),
            ))],
            compaction_bytes: COMPACTION_BYTES,
        })
    };
    let engine = open();
    engine.warm_known_acp_catalogs();
    assert!(engine.inner.acp_warm_scheduled.lock().unwrap().is_empty());
    assert_eq!(
        engine.list_models("acp_claude").unwrap()["models"],
        json!([])
    );
    assert!(
        engine
            .create_chat(workspace.to_str().unwrap(), "acp_claude", "paper/pro")
            .is_err()
    );
    let args = json!({"harness":"acp_claude","cwd":"draft-workspace-does-not-exist"});
    let known = call(&engine, "cached_acp_models", args.clone()).await;
    assert_eq!(known["result"]["known"], false);
    assert_eq!(known["result"]["models"], json!([]));
    assert!(
        !tmp.path().join("peer-starts").exists(),
        "passive catalog spawned a process"
    );
    let (catalog, duplicate) = tokio::join!(
        call(
            &engine,
            "list_acp_models",
            // An old New Session client sends a draft placeholder, not a real cwd.
            args.clone(),
        ),
        call(&engine, "list_acp_models", args)
    );
    assert_eq!(catalog["result"], duplicate["result"]);
    assert_eq!(
        fs::read_to_string(tmp.path().join("peer-starts")).unwrap(),
        "start\n"
    );
    assert_eq!(
        catalog["result"]["models"][1],
        json!({"id":"paper/pro","name":"Paper Pro"})
    );
    assert_eq!(catalog["result"]["current_model"], "paper/base");
    // A reasoning option for one model is not evidence it applies to another.
    let create =
        json!({"harness":"acp_claude","cwd":workspace,"model":"paper/pro","reasoning":"high"});
    assert!(call(&engine, "create_chat", create.clone()).await["error"].is_object());
    let picker = call(
        &engine,
        "list_acp_models",
        json!({"harness":"acp_claude","model":"paper/pro"}),
    )
    .await;
    assert_eq!(picker["result"]["current_model"], "paper/pro");
    assert_eq!(picker["result"]["reasoning"][1]["id"], "high");
    assert!(
        !workspace.join("wire.jsonl").exists(),
        "picker used the actual chat workspace"
    );
    let created = call(&engine, "create_chat", create).await;
    let chat_id = created["result"]["chat_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{created}"))
        .to_string();
    assert!(
        call(
            &engine,
            "list_acp_models",
            json!({"harness":"acp_factory","chat_id":chat_id})
        )
        .await["error"]
            .is_object()
    );
    assert!(engine.set_chat_options(&chat_id, "paper/pro", "").is_ok());
    assert_eq!(
        engine
            .ensure_session(&chat_id)
            .unwrap()
            .view()
            .meta
            .reasoning,
        "high"
    );
    assert!(engine.set_chat_permission(&chat_id, "auto_edit").is_err());
    assert!(engine.set_chat_plan_mode(&chat_id, true).is_err());
    assert!(
        engine
            .set_chat_options(&chat_id, "openai/gpt-6-luna", "max")
            .is_err()
    );
    assert_eq!(
        engine.queue_command(&chat_id, send("first")).unwrap(),
        QueueStatus::Processed
    );
    until_acp(&engine, || engine.live_runs() == 0).await;
    let binding = engine.lock().store.acp_binding(&chat_id).unwrap().unwrap();
    assert_eq!(binding.session_id, "fixture-session");
    let doc = engine.ensure_session(&chat_id).unwrap();
    let original = doc.view().meta;
    // The request cannot override a persisted workspace or its ACP binding.
    // An unrelated real folder in the saved metadata must not admit a probe.
    doc.set_workspace(&original.space_id, tmp.path().to_str().unwrap())
        .unwrap();
    let bad_binding = call(
        &engine,
        "list_acp_models",
        json!({"harness":"acp_claude","chat_id":chat_id,"cwd":workspace}),
    )
    .await;
    assert!(
        bad_binding["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("does not match"),
        "{bad_binding}"
    );
    doc.set_workspace(&original.space_id, &original.cwd)
        .unwrap();
    assert!(
        engine
            .lock()
            .store
            .native_session(&chat_id)
            .unwrap()
            .is_none()
    );
    engine.shutdown();
    drop(engine);

    let engine = open();
    let starts = fs::read_to_string(tmp.path().join("peer-starts")).unwrap();
    let cached = call(
        &engine,
        "cached_acp_models",
        json!({"harness":"acp_claude","model":"paper/pro"}),
    )
    .await;
    assert_eq!(cached["result"]["known"], true);
    assert_eq!(cached["result"]["updated_at_ms"], 5000);
    assert_eq!(cached["result"]["reasoning"][1]["id"], "high");
    assert_eq!(
        fs::read_to_string(tmp.path().join("peer-starts")).unwrap(),
        starts
    );
    fs::write(tmp.path().join("peer-offline"), "").unwrap();
    let refresh = call(
        &engine,
        "list_acp_models",
        json!({"harness":"acp_claude","model":"paper/pro"}),
    )
    .await;
    assert!(refresh["error"].is_object(), "{refresh}");
    assert_eq!(
        call(
            &engine,
            "cached_acp_models",
            json!({"harness":"acp_claude","model":"paper/pro"})
        )
        .await,
        cached
    );
    fs::remove_file(tmp.path().join("peer-offline")).unwrap();
    let warm_start_count = fs::read_to_string(tmp.path().join("peer-starts"))
        .unwrap()
        .lines()
        .count();
    let other = json!({"harness":"acp_claude","model":"paper/other"});
    assert_eq!(
        call(&engine, "cached_acp_models", other.clone()).await["result"]["known"],
        false
    );
    let wire_before_warm = fs::read(workspace.join("wire.jsonl")).unwrap();
    engine.warm_known_acp_catalogs();
    engine.warm_known_acp_catalogs();
    let warmed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let cached = call(&engine, "cached_acp_models", other.clone()).await;
            if cached["result"]["known"] == true {
                break cached;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("startup warm did not publish the exact unseen model");
    assert_eq!(warmed["result"]["current_model"], "paper/other");
    assert_eq!(warmed["result"]["reasoning"][1]["id"], "high");
    assert_eq!(
        fs::read_to_string(tmp.path().join("peer-starts"))
            .unwrap()
            .lines()
            .count(),
        warm_start_count + 1
    );
    assert_eq!(
        fs::read(workspace.join("wire.jsonl")).unwrap(),
        wire_before_warm
    );
    let saved = engine.ensure_session(&chat_id).unwrap().view().meta;
    assert_eq!(
        (&*saved.harness, &*saved.model, &*saved.reasoning),
        ("acp_claude", "paper/pro", "high")
    );
    engine.queue_command(&chat_id, send("ask")).unwrap();
    until_acp(&engine, || {
        engine.chat_status(&chat_id).as_deref() == Some("awaiting_input")
    })
    .await;
    assert!(engine.set_chat_options(&chat_id, "paper/base", "").is_err());
    let run_id = engine.lock().live[&chat_id][0].run_id.clone();
    let card = json!({"component":"callout","body":"Ready"});
    assert!(engine.store_acp_card(&chat_id, "stale", &card).is_err());
    let foreign = json!({"component":"dashboard","sections":[{"component":"model","path":"/tmp/other.png"}]});
    assert!(engine.store_acp_card(&chat_id, &run_id, &foreign).is_err());
    engine.store_acp_card(&chat_id, &run_id, &card).unwrap();
    let view = engine.ensure_session(&chat_id).unwrap().view();
    assert!(view.messages.iter().flat_map(|m| &m.parts).any(|part| {
        matches!(part, PartView::Ui { id, spec } if id == "callout" && spec == &card.to_string())
    }));
    let question_id = {
        let guard = engine.lock();
        let run = &guard.live[&chat_id][0];
        assert_eq!(run.asked[0].options.len(), 2);
        run.asked[0].id.clone()
    };
    let answer = |question_id: &str, value: &str| UserCommand::Answer {
        command_id: Uuid::new_v4(),
        question_id: question_id.to_string(),
        answers: vec![UserInputAnswer {
            question_id: question_id.to_string(),
            kind: QuestionKind::Select,
            value: value.to_string(),
        }],
    };
    assert_eq!(
        engine
            .queue_command(&chat_id, answer("stale", "once"))
            .unwrap(),
        QueueStatus::Rejected
    );
    assert_eq!(
        engine
            .queue_command(&chat_id, answer(&question_id, "always"))
            .unwrap(),
        QueueStatus::Rejected
    );
    assert!(receipt_of(&engine, &chat_id, &question_id).is_none());
    assert_eq!(
        engine
            .queue_command(&chat_id, answer(&question_id, "deny"))
            .unwrap(),
        QueueStatus::Processed
    );
    until_acp(&engine, || engine.live_runs() == 0).await;
    assert_eq!(
        receipt_of(&engine, &chat_id, &question_id)
            .unwrap()
            .decision,
        keel_proto::Decision::Denied
    );
    assert!(
        !engine
            .ensure_session(&chat_id)
            .unwrap()
            .view()
            .messages
            .iter()
            .any(|message| message.text.contains("REPLAY-NOT-A-NEW-TURN"))
    );
    let wire = fs::read_to_string(workspace.join("wire.jsonl")).unwrap();
    assert_eq!(
        wire.lines()
            .filter(|line| line.contains("\"method\":\"session/new\""))
            .count(),
        1
    );
    assert_eq!(
        wire.lines()
            .filter(|line| line.contains("\"method\":\"session/load\""))
            .count(),
        1
    );
    assert_eq!(
        wire.lines()
            .filter(|line| line.contains("\"method\":\"session/prompt\""))
            .count(),
        2
    );
    assert!(wire.contains("\"optionId\":\"deny\""));
    assert!(!wire.contains("\"optionId\":\"always\""));
    for turn in wire.split("\"method\":\"session/prompt\"").take(2) {
        assert!(
            turn.contains("\"configId\":\"chosen-model\"")
                && turn.contains("\"value\":\"paper/pro\"")
        );
        assert!(
            turn.contains("\"configId\":\"chosen-effort\"") && turn.contains("\"value\":\"high\"")
        );
    }

    let source = tmp.path().join("shot.png");
    image::RgbImage::new(3, 2).save(&source).unwrap();
    let image = crate::attachments::attach_file(&tmp.path().join("profile"), &source, None).unwrap();
    let mut upload = send("");
    if let UserCommand::Send { attachments, .. } = &mut upload {
        attachments.push(image.clone());
    }
    engine.queue_command(&chat_id, upload).unwrap();
    until_acp(&engine, || engine.live_runs() == 0).await;
    let wire = fs::read_to_string(workspace.join("wire.jsonl")).unwrap();
    let frame: Value = serde_json::from_str(wire.lines().last().unwrap()).unwrap();
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(fs::read(source).unwrap());
    assert_eq!(frame["params"]["prompt"], json!([{"type":"image","mimeType":"image/png","data":data}]));
    assert!(engine.ensure_session(&chat_id).unwrap().view().messages.iter()
        .any(|message| message.attachments == [image.clone()]));

    let reply = call(&engine, "set_chat_options",
        json!({"chat_id":chat_id, "permission":"full_access"})).await;
    assert!(reply["result"].is_object(), "{reply}");
    engine.queue_command(&chat_id, send("ask")).unwrap();
    until_acp(&engine, || engine.live_runs() == 0).await;
    let wire = fs::read_to_string(workspace.join("wire.jsonl")).unwrap();
    assert!(wire.contains(r#""optionId":"once""#));
    assert!(!wire.contains(r#""optionId":"always""#));
    engine.set_chat_permission(&chat_id, "ask").unwrap();

    engine.queue_command(&chat_id, send("ask")).unwrap();
    until_acp(&engine, || {
        engine.chat_status(&chat_id).as_deref() == Some("awaiting_input")
    })
    .await;
    let second = engine.lock().live[&chat_id][0].asked[0].id.clone();
    engine
        .queue_command(
            &chat_id,
            UserCommand::Interrupt {
                command_id: Uuid::new_v4(),
            },
        )
        .unwrap();
    until_acp(&engine, || engine.live_runs() == 0).await;
    assert_eq!(
        receipt_of(&engine, &chat_id, &second).unwrap().decision,
        keel_proto::Decision::Stopped
    );
    assert!(
        fs::read_to_string(workspace.join("wire.jsonl"))
            .unwrap()
            .contains("\"method\":\"session/cancel\"")
    );
    // The interrupted session reconnects and must honor the new capabilities.
    fs::write(workspace.join("text-only"), "").unwrap();
    let mut mixed = send("inspect this image");
    if let UserCommand::Send { attachments, .. } = &mut mixed {
        attachments.push(image);
    }
    engine.queue_command(&chat_id, mixed).unwrap();
    until_acp(&engine, || engine.live_runs() == 0).await;
    assert_eq!(engine.chat_status(&chat_id).as_deref(), Some("aborted"));
    let wire = fs::read_to_string(workspace.join("wire.jsonl")).unwrap();
    assert!(!wire.contains("inspect this image"));
    engine.shutdown();
}

#[test]
fn memory_rpcs_write_list_prompt_and_refuse_bad_params() {
    assert_eq!(
        keel_harness::MEMORY_PROTO,
        keel_rpc::PROTO_VERSION,
        "the memory extension's hello"
    );
    let tmp = Tmp::new("memory-rpc");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let (outbound, _rx) = Outbound::pair();
    let call = |method: &str, params: Value| -> Value {
        let request = RpcRequest {
            id: method.into(),
            method: method.into(),
            params,
        };
        serde_json::from_str(&engine.handle(&request, &outbound).expect("sync reply")).unwrap()
    };
    let home = tmp.path().join("profile/harnesses/keel");

    let empty = call("memory_list", json!({}));
    assert_eq!(empty["result"]["user"]["notes"], json!([]), "{empty}");
    assert_eq!(empty["result"]["project"], Value::Null, "{empty}");
    assert!(
        !home.join("agent/memory").exists(),
        "a read creates nothing"
    );

    let wrote = call(
        "memory_write",
        json!({ "scope": "user", "action": "upsert", "slug": "tabs", "type": "feedback",
                "description": "Indent with tabs", "body": "Kevin wants tabs." }),
    );
    assert_eq!(wrote["result"]["over_cap"], json!(false), "{wrote}");
    assert!(home.join("agent/memory/tabs.md").is_file());

    let list = call("memory_list", json!({}));
    assert_eq!(
        list["result"]["user"]["notes"][0]["slug"],
        json!("tabs"),
        "{list}"
    );
    let prompt = call("memory_prompt", json!({}));
    let text = prompt["result"]["text"].as_str().unwrap();
    assert!(text.starts_with(keel_harness::MEMORY_PREAMBLE), "{text}");
    assert!(
        text.contains("- [tabs](tabs.md) — Indent with tabs"),
        "{text}"
    );
    assert!(text.contains("This chat has no folder."), "{text}");
    let read = call("memory_read", json!({ "scope": "user", "slug": "tabs" }));
    assert_eq!(read["result"]["body"], json!("Kevin wants tabs."), "{read}");

    for (method, params) in [
        (
            "memory_write",
            json!({ "scope": "user", "action": "upsert", "slug": "../x", "type": "user", "description": "d" }),
        ),
        (
            "memory_write",
            json!({ "scope": "user", "action": "shred", "slug": "tabs" }),
        ),
        (
            "memory_write",
            json!({ "scope": "project", "action": "archive", "slug": "tabs" }),
        ),
        (
            "memory_read",
            json!({ "scope": "user", "cwd": "relative/dir" }),
        ),
        ("memory_read", json!({ "scope": "galaxy" })),
    ] {
        let reply = call(method, params.clone());
        assert_eq!(
            reply["error"]["code"],
            json!("bad_params"),
            "{params} -> {reply}"
        );
    }

    let deleted = call("memory_delete", json!({ "scope": "user", "slug": "tabs" }));
    assert!(deleted.get("result").is_some(), "{deleted}");
    assert_eq!(
        call("memory_list", json!({}))["result"]["user"]["notes"],
        json!([])
    );
}

#[test]
fn scratch_chats_get_isolated_dirs_and_delete_cleans_them_up() {
    let tmp = Tmp::new("scratch-iso");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let (outbound, _rx) = Outbound::pair();
    let call = |method: &str, params: Value| -> Value {
        let request = RpcRequest {
            id: method.into(),
            method: method.into(),
            params,
        };
        serde_json::from_str(&engine.handle(&request, &outbound).expect("sync reply")).unwrap()
    };

    let bad = call(
        "create_chat",
        json!({ "harness": "mock", "model": "mock", "scratch": true, "use_worktree": true }),
    );
    assert_eq!(bad["error"]["code"], json!("bad_params"), "{bad}");

    let a = call(
        "create_chat",
        json!({ "harness": "mock", "model": "mock", "scratch": true }),
    );
    let b = call(
        "create_chat",
        json!({ "harness": "mock", "model": "mock", "scratch": true }),
    );
    let chat_a = a["result"]["chat_id"].as_str().unwrap().to_string();
    let chat_b = b["result"]["chat_id"].as_str().unwrap().to_string();
    let space_a = a["result"]["space_id"].as_str().unwrap().to_string();
    let space_b = b["result"]["space_id"].as_str().unwrap().to_string();
    let cwd_a = PathBuf::from(a["result"]["cwd"].as_str().unwrap());
    let cwd_b = PathBuf::from(b["result"]["cwd"].as_str().unwrap());

    assert_ne!(chat_a, chat_b);
    assert_eq!(space_a, space_b);
    assert_ne!(cwd_a, cwd_b);
    assert!(cwd_a.is_dir() && cwd_b.is_dir());
    let data_dir = super::compute_data_dir(&tmp.path().join("profile"));
    assert!(repo::is_engine_scratch(&data_dir, &cwd_a));
    assert!(repo::is_engine_scratch(&data_dir, &cwd_b));

    let view = engine.lock().store.registry().view();
    assert_eq!(view.spaces.len(), 1);
    assert_eq!(view.spaces[0].name, "No project");
    assert!(!view.spaces[0].git_detected);

    fs::write(cwd_a.join("note.md"), "alpha").unwrap();
    fs::write(cwd_b.join("other.md"), "beta").unwrap();
    assert!(!cwd_b.join("note.md").exists());

    let summary = call("chat_git_summary", json!({ "chat_id": chat_a }));
    assert_eq!(summary["result"]["repo"], json!(false), "{summary}");
    let branches = call("chat_branches", json!({ "chat_id": chat_a }));
    assert_eq!(branches["error"]["code"], json!("bad_params"), "{branches}");

    let deleted = call("delete_chats", json!({ "chat_ids": [chat_a] }));
    assert!(deleted.get("result").is_some(), "{deleted}");
    assert!(
        !cwd_a.exists(),
        "deleted chat's scratch folder should be removed"
    );
    assert!(
        cwd_b.join("other.md").is_file(),
        "sibling scratch folder must remain"
    );
}

#[test]
fn scratch_and_legacy_no_project_dirs_have_no_project_memory_or_skills() {
    let tmp = Tmp::new("scratch-guards");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let (outbound, _rx) = Outbound::pair();
    let call = |method: &str, params: Value| -> Value {
        let request = RpcRequest {
            id: method.into(),
            method: method.into(),
            params,
        };
        serde_json::from_str(&engine.handle(&request, &outbound).expect("sync reply")).unwrap()
    };

    let chat_id = engine.create_scratch_chat("mock", "mock").unwrap();
    let scratch_cwd = PathBuf::from(
        engine
            .lock()
            .store
            .registry()
            .view()
            .chats
            .into_iter()
            .find(|c| c.id == chat_id)
            .unwrap()
            .cwd,
    );
    let data_dir = super::compute_data_dir(&tmp.path().join("profile"));
    let legacy = data_dir.join("No project");
    fs::create_dir_all(&legacy).unwrap();

    for dir in [&scratch_cwd, &legacy] {
        assert!(engine.non_scratch_cwd(Some(dir.clone())).is_none());
        let list = call("memory_list", json!({ "cwd": dir }));
        assert_eq!(list["result"]["project"], Value::Null, "{list}");
        let prompt = call("memory_prompt", json!({ "cwd": dir }));
        assert!(
            prompt["result"]["text"]
                .as_str()
                .unwrap()
                .contains("This chat has no folder."),
            "{prompt}"
        );
        let write = call(
            "memory_write",
            json!({ "scope": "project", "cwd": dir, "action": "upsert", "slug": "x", "type": "project", "description": "d", "body": "b" }),
        );
        assert_eq!(write["error"]["code"], json!("bad_params"), "{write}");
    }
}

#[test]
fn move_chat_to_folder_promotes_scratch_and_checks_collisions() {
    let tmp = Tmp::new("scratch-move");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let (outbound, _rx) = Outbound::pair();
    let call = |method: &str, params: Value| -> Value {
        let request = RpcRequest {
            id: method.into(),
            method: method.into(),
            params,
        };
        serde_json::from_str(&engine.handle(&request, &outbound).expect("sync reply")).unwrap()
    };

    let created = call(
        "create_chat",
        json!({ "harness": "mock", "model": "mock", "scratch": true }),
    );
    let chat_id = created["result"]["chat_id"].as_str().unwrap().to_string();
    let scratch_space_id = created["result"]["space_id"].as_str().unwrap().to_string();
    let old_cwd = PathBuf::from(created["result"]["cwd"].as_str().unwrap());
    fs::create_dir_all(old_cwd.join("notes")).unwrap();
    fs::write(old_cwd.join("notes/plan.md"), "draft plan").unwrap();

    let busy = tmp.path().join("busy_target");
    fs::create_dir_all(busy.join("notes")).unwrap();
    fs::write(busy.join("notes/plan.md"), "existing file").unwrap();
    let conflict = call(
        "move_chat_to_folder",
        json!({ "chat_id": chat_id, "path": busy }),
    );
    assert_eq!(conflict["error"]["code"], json!("bad_params"), "{conflict}");
    assert!(old_cwd.join("notes/plan.md").is_file());
    assert_eq!(
        fs::read_to_string(busy.join("notes/plan.md")).unwrap(),
        "existing file"
    );

    let data_dir = super::compute_data_dir(&tmp.path().join("profile"));
    let bad_scratch = call(
        "move_chat_to_folder",
        json!({ "chat_id": chat_id, "path": repo::scratch_root(&data_dir) }),
    );
    assert_eq!(
        bad_scratch["error"]["code"],
        json!("bad_params"),
        "{bad_scratch}"
    );

    let clean = tmp.path().join("clean_target");
    fs::create_dir_all(&clean).unwrap();
    let canon_clean = clean.canonicalize().unwrap();
    let moved = call(
        "move_chat_to_folder",
        json!({ "chat_id": chat_id, "path": clean }),
    );
    let new_space_id = moved["result"]["space_id"].as_str().unwrap().to_string();
    assert_ne!(new_space_id, scratch_space_id);
    assert_eq!(moved["result"]["cwd"], json!(canon_clean.to_string_lossy()));
    assert_eq!(
        fs::read_to_string(clean.join("notes/plan.md")).unwrap(),
        "draft plan"
    );
    assert!(!old_cwd.exists());

    let view = engine.lock().store.registry().view();
    let row = view.chats.into_iter().find(|c| c.id == chat_id).unwrap();
    assert_eq!(row.space_id, new_space_id);
    assert_eq!(row.cwd, canon_clean.to_string_lossy());

    let again = call(
        "move_chat_to_folder",
        json!({ "chat_id": chat_id, "path": busy }),
    );
    assert_eq!(again["error"]["code"], json!("bad_params"), "{again}");
}

#[tokio::test]
async fn prepare_start_marks_scratch_and_recreates_missing_dir() {
    let tmp = Tmp::new("scratch-start");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat_id = engine.create_scratch_chat("mock", "mock").unwrap();
    let cwd = PathBuf::from(
        engine
            .lock()
            .store
            .registry()
            .view()
            .chats
            .into_iter()
            .find(|c| c.id == chat_id)
            .unwrap()
            .cwd,
    );
    fs::remove_dir_all(&cwd).unwrap();
    assert!(!cwd.exists());

    assert_eq!(
        engine
            .queue_command(&chat_id, send("hello scratch"))
            .unwrap(),
        QueueStatus::Processed
    );
    until(&engine, || harness.runs() > 0).await;
    assert!(harness.scratch());
    assert!(cwd.is_dir());
}

struct AccountTestHarness {
    inner: Arc<MockHarness>,
    calls: Mutex<Vec<(&'static str, String, Option<String>)>>,
}

#[async_trait::async_trait]
impl keel_harness::Harness for AccountTestHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Keel
    }
    fn display_name(&self) -> &str {
        "Keel fixture"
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
    async fn models(&self) -> Result<Vec<keel_harness::Model>, keel_harness::HarnessError> {
        self.inner.models().await
    }
    async fn reasoning_levels(
        &self,
        model: &keel_harness::ModelId,
    ) -> Result<Vec<keel_harness::ReasoningLevel>, keel_harness::HarnessError> {
        self.inner.reasoning_levels(model).await
    }
    async fn set_api_key(
        &self,
        provider: &str,
        api_key: &str,
    ) -> Result<(), keel_harness::HarnessError> {
        self.calls
            .lock()
            .unwrap()
            .push(("set", provider.to_string(), Some(api_key.to_string())));
        Ok(())
    }
    async fn remove_credential(&self, provider: &str) -> Result<(), keel_harness::HarnessError> {
        self.calls
            .lock()
            .unwrap()
            .push(("remove", provider.to_string(), None));
        Ok(())
    }
    async fn run(
        &self,
        spec: keel_harness::SessionSpec,
        controls: keel_harness::RunControls,
    ) -> Result<
        std::pin::Pin<
            Box<dyn futures::Stream<Item = Result<AgentEvent, keel_harness::HarnessError>> + Send>,
        >,
        keel_harness::HarnessError,
    > {
        self.inner.run(spec, controls).await
    }
}

#[test]
fn provider_credential_rpcs_validate_and_clear_model_cache() {
    let tmp = Tmp::new("acct-rpc");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(AccountTestHarness {
        inner: Arc::new(MockHarness::echo()),
        calls: Mutex::new(Vec::new()),
    });
    let store = DocsStore::open(tmp.path().join("profile")).expect("store");
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![harness.clone()],
        compaction_bytes: COMPACTION_BYTES,
    });
    let (outbound, _rx) = Outbound::pair();
    let call = |method: &str, params: Value| -> Value {
        let req = RpcRequest {
            id: "r1".into(),
            method: method.into(),
            params,
        };
        serde_json::from_str(&engine.handle(&req, &outbound).expect("sync reply")).unwrap()
    };

    // Seed models cache so we verify both RPCs invalidate it.
    engine
        .inner
        .models
        .lock()
        .unwrap()
        .insert("keel".into(), json!([{"id": "mock", "name": "Mock"}]));
    let set_resp = call(
        "set_provider_api_key",
        json!({ "provider": "opencode", "api_key": "sk-test-123" }),
    );
    assert!(set_resp.get("result").is_some(), "{set_resp}");
    assert!(engine.inner.models.lock().unwrap().is_empty());

    let empty_key = call(
        "set_provider_api_key",
        json!({ "provider": "opencode", "api_key": "   " }),
    );
    assert_eq!(empty_key["error"]["code"], json!("bad_params"));

    engine
        .inner
        .models
        .lock()
        .unwrap()
        .insert("keel".into(), json!([]));
    let rm_resp = call("disconnect_provider", json!({ "provider": "xai" }));
    assert!(rm_resp.get("result").is_some(), "{rm_resp}");
    assert!(engine.inner.models.lock().unwrap().is_empty());

    let calls = harness.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![
            ("set", "opencode".into(), Some("sk-test-123".into())),
            ("remove", "xai".into(), None),
        ]
    );
}

#[test]
fn bots_rpc_lifecycle_and_dr_keelee_protection() {
    let tmp = Tmp::new("bots-rpc");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::echo());
    let store = DocsStore::open(tmp.path().join("profile")).expect("store");
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![harness],
        compaction_bytes: COMPACTION_BYTES,
    });
    let (outbound, _rx) = Outbound::pair();
    let call = |method: &str, params: Value| -> Value {
        let req = RpcRequest {
            id: "b1".into(),
            method: method.into(),
            params,
        };
        serde_json::from_str(&engine.handle(&req, &outbound).expect("sync reply")).unwrap()
    };

    let listed = call("bots_list", json!({}));
    let bots = listed["result"]["bots"].as_array().expect("bots array");
    assert_eq!(bots.len(), 1);
    assert_eq!(bots[0]["id"], json!("dr-keelee"));
    assert_eq!(bots[0]["name"], json!("Dr. Keelee"));
    assert_eq!(bots[0]["appearance"]["portrait"], json!(keel_proto::bots::DR_KEELEE_PORTRAIT));

    // 2. Dr. Keelee cannot be deleted.
    let del_dr = call("bots_delete", json!({ "id": "dr-keelee" }));
    assert_eq!(del_dr["error"]["code"], json!("bad_params"));

    // 3. Create a teammate and direct chat.
    let created = call(
        "bots_create",
        json!({
            "name": "Scout",
            "tagline": "Strict PR reviewer",
            "system_prompt": "Review PRs tersely.",
            "anti_jobs": ["never bikeshed formatting"]
        }),
    );
    let bot_id = created["result"]["bot_id"]
        .as_str()
        .expect("bot_id")
        .to_string();
    let chat_id = created["result"]["chat_id"]
        .as_str()
        .expect("chat_id")
        .to_string();
    assert!(!bot_id.is_empty());
    let duplicate = call("bots_create", json!({"name": " sCOUt "}));
    assert_eq!(duplicate["error"]["code"], "bad_params");
    let conflict = call("bots_update", json!({"id": bot_id, "name": "Dr. Keelee"}));
    assert_eq!(conflict["error"]["code"], "bad_params");
    assert!(!chat_id.is_empty());

    let listed = call("bots_list", json!({}));
    let scout = &listed["result"]["bots"][1];
    assert_eq!(scout["appearance"]["portrait"], json!(keel_proto::bots::InkPortrait::default()));

    // 4. Customize name, accent and portrait.
    let updated = call(
        "bots_update",
        json!({
            "id": bot_id,
            "name": "Captain Scout",
            "appearance": {
                "color": "indigo",
                "portrait": {"glasses":"round"}
            }
        }),
    );
    assert_eq!(updated["result"]["bot"]["name"], json!("Captain Scout"));
    assert_eq!(
        updated["result"]["bot"]["appearance"]["color"],
        json!("indigo")
    );
    assert_eq!(updated["result"]["bot"]["appearance"]["portrait"]["glasses"], "round");

    // 4b. Custom image/GIF avatar persists, survives unrelated updates, and clears on null.
    let avatar_dir = tmp
        .path()
        .join("profile")
        .join("bots")
        .join(&bot_id)
        .join("avatar");
    std::fs::create_dir_all(&avatar_dir).expect("avatar dir");
    std::fs::write(avatar_dir.join("avatar-1.gif"), b"GIF89a").expect("gif");
    std::fs::write(avatar_dir.join("stale.png"), b"old").expect("stale");

    let with_avatar = call(
        "bots_update",
        json!({ "id": bot_id, "avatar": "avatar-1.gif" }),
    );
    assert_eq!(
        with_avatar["result"]["bot"]["avatar"],
        json!("avatar-1.gif")
    );
    assert!(avatar_dir.join("avatar-1.gif").exists());
    assert!(!avatar_dir.join("stale.png").exists());

    let renamed = call(
        "bots_update",
        json!({ "id": bot_id, "name": "Scout Prime" }),
    );
    assert_eq!(renamed["result"]["bot"]["avatar"], json!("avatar-1.gif"));

    let bad_avatar = call(
        "bots_update",
        json!({ "id": bot_id, "avatar": "../escape.gif" }),
    );
    assert_eq!(bad_avatar["error"]["code"], json!("bad_params"));

    let cleared = call("bots_update", json!({ "id": bot_id, "avatar": null }));
    assert_eq!(cleared["result"]["bot"]["avatar"], Value::Null);
    assert!(!avatar_dir.exists());

    // 5. Resetting DM creates a fresh 1:1 chat id while preserving per-bot OptMem data.
    let scout_mem_dir = tmp
        .path()
        .join("profile")
        .join("bots")
        .join(&bot_id)
        .join("memory");
    std::fs::create_dir_all(&scout_mem_dir).expect("create bot memory dir");
    let scout_log = scout_mem_dir.join("LOG.txt");
    std::fs::write(&scout_log, "entry-1\n").expect("write bot LOG.txt");

    let reset = call("bots_ensure_chat", json!({ "id": bot_id, "reset": true }));
    let new_chat_id = reset["result"]["chat_id"].as_str().expect("new chat_id");
    assert_ne!(new_chat_id, chat_id);
    assert!(
        scout_log.exists(),
        "resetting a bot DM thread must preserve its persistent memory directory"
    );

    // 6. Deleting created bot succeeds, cleans up its bots/<id>/ directory, and leaves only Dr. Keelee.
    let deleted = call("bots_delete", json!({ "id": bot_id }));
    assert_eq!(deleted["result"]["deleted"], json!(bot_id));
    assert!(
        !tmp.path()
            .join("profile")
            .join("bots")
            .join(&bot_id)
            .exists(),
        "deleting a bot must clean up its bots/<id>/ memory directory"
    );
    let final_list = call("bots_list", json!({}));
    assert_eq!(final_list["result"]["bots"].as_array().unwrap().len(), 1);
    let replacement = call("bots_create", json!({"name": "Scout"}));
    assert_ne!(replacement["result"]["bot_id"].as_str().unwrap(), bot_id);
}

#[test]
fn bots_create_portrait_is_defaulted_and_validated_before_allocating_chat() {
    let tmp = Tmp::new("bots-portrait-rpc");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let (outbound, _rx) = Outbound::pair();
    let call = |method: &str, params: Value| -> Value {
        let req = RpcRequest {
            id: "ink".into(),
            method: method.into(),
            params,
        };
        serde_json::from_str(&engine.handle(&req, &outbound).expect("sync reply")).unwrap()
    };

    let default_bot = call("bots_create", json!({ "name": "Scout" }));
    let default_id = default_bot["result"]["bot_id"].as_str().unwrap();
    assert_eq!(default_bot["result"]["portrait"], json!(keel_proto::bots::InkPortrait::default()));
    let path = tmp.path().join("profile").join(keel_proto::bots::FILE);
    let registry_before = fs::read_to_string(&path).expect("bots registry exists");
    let chat_count = || engine.lock().store.registry().view().chats.len();
    let count_before = chat_count();
    for invalid in [json!({ "glasses": "laser" }), json!({ "earing": "round" })] {
        let rejected = call(
            "bots_create",
            json!({ "name": "Ink", "portrait": invalid }),
        );
        assert_eq!(rejected["error"]["code"], "bad_params", "{rejected}");
        assert_eq!(chat_count(), count_before);
        assert_eq!(fs::read_to_string(&path).unwrap(), registry_before);
    }

    let created = call(
        "bots_create",
        json!({
            "name": "Ink",
            "portrait": { "face": "tapered", "glasses": "round", "mouth": "quiet_smile" },
        }),
    );
    let ink_id = created["result"]["bot_id"].as_str().unwrap();
    assert_eq!(created["result"]["portrait"]["face"], "tapered");
    assert_eq!(created["result"]["portrait"]["glasses"], "round");
    assert_eq!(created["result"]["portrait"]["mouth"], "quiet_smile");
    assert_eq!(chat_count(), count_before + 1);

    let listed = call("bots_list", json!({}));
    let bots = listed["result"]["bots"].as_array().unwrap();
    let scout = bots.iter().find(|bot| bot["id"] == default_id).unwrap();
    assert_eq!(scout["appearance"]["portrait"], default_bot["result"]["portrait"]);
    let creator = bots.iter().find(|bot| bot["id"] == "dr-keelee").unwrap();
    assert_eq!(
        creator["appearance"]["portrait"],
        serde_json::to_value(keel_proto::bots::DR_KEELEE_PORTRAIT).unwrap()
    );
    let saved = keel_proto::bots::BotsStore::parse(&fs::read_to_string(&path).unwrap());
    let ink = saved.by_id(ink_id).unwrap().appearance.portrait;
    assert_eq!(created["result"]["portrait"], serde_json::to_value(ink).unwrap());
}

fn send_to(text: &str, bot: &str) -> UserCommand {
    let mut command = send(text);
    if let UserCommand::Send { target_bot, .. } = &mut command {
        *target_bot = Some(bot.to_string());
    }
    command
}

fn write_bot(profile: &Path, id: &str, name: &str) {
    write_bots(profile, &[(id, name, None)]);
}

fn write_bots(profile: &Path, bots: &[(&str, &str, Option<&str>)]) {
    let bots: Vec<Value> = bots
        .iter()
        .map(|(id, name, chat_id)| {
            json!({
                "id": id,
                "name": name,
                "tagline": "Finds things",
                "chat_id": chat_id,
            })
        })
        .collect();
    let path = profile.join(keel_proto::bots::FILE);
    fs::write(&path, json!({ "bots": bots }).to_string()).expect("bots.json");
}

fn text_reply(message_id: &str, text: &str) -> Vec<Step> {
    vec![
        Step::Emit(AgentEvent::Text {
            message_id: message_id.to_string(),
            part_id: "p".to_string(),
            delta: text.to_string(),
            subagent: None,
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]
}

#[tokio::test]
async fn tagged_bot_turn_uses_chat_folder_permission_and_own_session() {
    let tmp = Tmp::new("tagged-bot");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(
        MockHarness::script(vec![
            Step::Emit(AgentEvent::Text {
                message_id: "bot-reply".to_string(),
                part_id: "p".to_string(),
                delta: "ok".to_string(),
                subagent: None,
            }),
            Step::Emit(AgentEvent::Done {
                status: TurnStatus::Completed {},
            }),
        ])
        .with_all_permissions(),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bot(&tmp.path().join("profile"), "scout", "Scout");
    engine
        .set_chat_permission(&chat, "auto_edit")
        .expect("permission");
    engine.testing_put_native(&chat, "main-id", "/tmp/main.jsonl");
    engine.testing_put_bot_native(&chat, "scout", "/tmp/scout.jsonl");

    engine
        .queue_command(&chat, send_to("find it", "scout"))
        .expect("send");
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(harness.bot().as_deref(), Some("scout"));
    assert_eq!(
        harness.model(),
        "mock",
        "a bot without its own model falls back to the chat"
    );
    assert_eq!(
        harness.cwd(),
        Path::new("/tmp/keel-work")
            .canonicalize()
            .expect("work dir")
    );
    assert_eq!(harness.permission(), PermissionMode::AutoEdit);
    assert!(!harness.allow_external_paths());
    assert_eq!(harness.resumed().as_deref(), Some("/tmp/scout.jsonl"));
    assert_eq!(
        engine.testing_native_meta(&chat),
        "/tmp/main.jsonl",
        "a tagged bot turn must not take over the chat's own session"
    );

    until(&engine, || {
        engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;
    {
        let state = engine.lock();
        let view = state.store.session(&chat).expect("session").view();
        let reply = view
            .messages
            .iter()
            .find(|message| message.bot_id.as_deref() == Some("scout"))
            .expect("bot reply");
        assert_eq!(reply.role, "assistant");
        assert_eq!(reply.text, "ok");
        assert_eq!(view.meta.seen.get("bot:scout"), Some(&1));
    }

    engine.testing_store_bot_native(&chat, "scout", "/tmp/scout-next.jsonl");
    assert_eq!(
        engine.testing_bot_native_meta(&chat, "scout"),
        "/tmp/scout-next.jsonl"
    );
    assert_eq!(engine.testing_native_meta(&chat), "/tmp/main.jsonl");
}

#[cfg(target_os = "macos")]
#[test]
fn teammate_note_edits_reject_stale_text_and_clear_old_summaries() {
    let tmp = Tmp::new("teammate-notes");
    let dir = tmp.path.join("memory");
    fs::create_dir_all(dir.join("TREE")).unwrap();
    fs::write(dir.join("TREE/old"), "old summary").unwrap();
    let first = "#0 2026-01-01 Original";
    fs::write(dir.join("LOG.txt"), format!("{first:<319}\n")).unwrap();
    assert!(keel_harness::revise_bot_note(&dir, "wrong", None).is_err());
    keel_harness::revise_bot_note(&dir, first, Some("Updated")).unwrap();
    let entries = keel_harness::recent_bot_notes(&dir).unwrap();
    assert_eq!(entries, vec!["#0 2026-01-01 Updated"]);
    assert!(!dir.join("TREE/old").exists());
    assert!(keel_harness::revise_bot_note(&dir, first, None).is_err());
    keel_harness::revise_bot_note(&dir, &entries[0], None).unwrap();
    assert!(keel_harness::recent_bot_notes(&dir).unwrap().is_empty());
}

#[tokio::test]
async fn bot_dm_followups_queue_until_explicit_redirect() {
    let tmp = Tmp::new("bot-dm-followup");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(MockHarness::script(vec![
        Step::Wait,
        Step::Emit(AgentEvent::Done { status: TurnStatus::Interrupted {} }),
    ]).with_all_permissions());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);

    let (outbound, _rx) = Outbound::pair();
    let req = RpcRequest {
        id: "b1".into(),
        method: "bots_ensure_chat".into(),
        params: json!({ "id": "dr-keelee" }),
    };
    let res: Value =
        serde_json::from_str(&engine.handle(&req, &outbound).expect("sync reply")).expect("json");
    let bot_chat = res["result"]["chat_id"]
        .as_str()
        .expect("bot chat_id")
        .to_string();

    engine.queue_command(&bot_chat, send("start")).unwrap();
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(engine.queue_command(&bot_chat, send("how far?")).unwrap(), QueueStatus::Queued);
    assert!(harness.observed().is_empty());
    assert_eq!(harness.runs(), 1);
    assert_eq!(engine.queue_command(&bot_chat, send("/redirect make it green")).unwrap(), QueueStatus::Queued);
    until(&engine, || harness.runs() >= 2).await;
    assert_eq!(harness.observed(), vec![ControlMsg::Interrupt]);
    assert!(harness.initial_text().ends_with("make it green"));
}

#[tokio::test]
async fn bot_dm_access_requires_explicit_opt_in() {
    let tmp = Tmp::new("bot-dm-full-access");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(MockHarness::echo().with_all_permissions());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);

    let (outbound, _rx) = Outbound::pair();
    let req = RpcRequest {
        id: "b1".into(),
        method: "bots_ensure_chat".into(),
        params: json!({ "id": "dr-keelee" }),
    };
    let res: Value =
        serde_json::from_str(&engine.handle(&req, &outbound).expect("sync reply")).expect("json");
    let bot_chat = res["result"]["chat_id"]
        .as_str()
        .expect("bot chat_id")
        .to_string();

    engine
        .queue_command(&bot_chat, send("check /tmp/some-repo"))
        .expect("send");
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(harness.bot().as_deref(), Some("dr-keelee"));
    assert_eq!(harness.permission(), PermissionMode::Ask);
    assert!(!harness.plan_mode());
    assert!(harness.scratch());
    assert!(!harness.allow_external_paths());

    until(&engine, || {
        engine.chat_status(&bot_chat).as_deref() == Some("idle")
    })
    .await;
}

#[tokio::test]
async fn multi_bot_mention_fans_out_into_parallel_direct_bot_runs() {
    let tmp = Tmp::new("multi-bot-team");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(
        MockHarness::script(text_reply("fallback", "unused"))
            .with_bot_script("scout", text_reply("scout-reply", "Scout here!"))
            .with_bot_script("rivet", text_reply("rivet-reply", "Rivet here!")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bots(
        &tmp.path().join("profile"),
        &[("scout", "Scout", None), ("rivet", "Rivet", None)],
    );

    engine
        .queue_command(&chat, send("@Scout @Rivet yoooooo"))
        .expect("send");
    until(&engine, || {
        harness.runs() == 2 && engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;

    let state = engine.lock();
    let view = state.store.session(&chat).expect("session").view();
    let bot_replies: Vec<(&str, &str)> = view
        .messages
        .iter()
        .filter(|m| m.role == "assistant")
        .filter_map(|m| Some((m.bot_id.as_deref()?, m.text.as_str())))
        .collect();
    assert_eq!(bot_replies.len(), 2);
    assert!(bot_replies.contains(&("scout", "Scout here!")));
    assert!(bot_replies.contains(&("rivet", "Rivet here!")));
}

#[tokio::test]
async fn main_agent_reply_mentioning_multiple_bots_fans_out_in_parallel() {
    let tmp = Tmp::new("main-reply-multi-bot");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(
        MockHarness::script(text_reply(
            "main-reply",
            "@Scout @Rivet say hi to each other!",
        ))
        .with_bot_script("scout", text_reply("scout-hi", "Hi Rivet!"))
        .with_bot_script("rivet", text_reply("rivet-hi", "Hi Scout!")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bots(
        &tmp.path().join("profile"),
        &[("scout", "Scout", None), ("rivet", "Rivet", None)],
    );

    engine
        .queue_command(
            &chat,
            send("bring the bots in and have them say hi to each other"),
        )
        .expect("send");
    until(&engine, || {
        harness.runs() == 3 && engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;

    let state = engine.lock();
    let view = state.store.session(&chat).expect("session").view();
    let bot_replies: Vec<(&str, &str)> = view
        .messages
        .iter()
        .filter(|m| m.role == "assistant")
        .filter_map(|m| Some((m.bot_id.as_deref()?, m.text.as_str())))
        .collect();
    assert_eq!(bot_replies.len(), 2);
    assert!(bot_replies.contains(&("scout", "Hi Rivet!")));
    assert!(bot_replies.contains(&("rivet", "Hi Scout!")));
    // Bots are never exposed as subagent tools.
    assert!(harness.team_bots().is_empty());
}

#[tokio::test]
async fn typed_mention_routes_to_the_bot_and_uses_its_chat_model() {
    let tmp = Tmp::new("typed-bot-model");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(MockHarness::script(text_reply("bot-reply", "ok")));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    {
        let mut state = engine.lock();
        put_chat(
            &mut state.store,
            DEVICE,
            "rivet-dm",
            DEVICE,
            0,
            false,
            "idle",
        );
        state
            .store
            .registry()
            .set_chat_model("rivet-dm", "mock-bot", "high")
            .expect("bot model");
        state
            .store
            .session("rivet-dm")
            .expect("bot session")
            .set_options("mock-bot", "high")
            .expect("bot options");
        state.dirty = true;
    }
    write_bots(
        &tmp.path().join("profile"),
        &[("rivet", "Rivet", Some("rivet-dm"))],
    );

    // No chip: the typed @Rivet alone addresses the bot.
    engine
        .queue_command(&chat, send("@rIvEt find the bug"))
        .expect("send");
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(harness.bot().as_deref(), Some("rivet"));
    assert_eq!(harness.model(), "mock-bot");
    assert_eq!(harness.reasoning().as_deref(), Some("high"));
    until(&engine, || {
        engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;

    let state = engine.lock();
    let view = state.store.session(&chat).expect("session").view();
    let reply = view
        .messages
        .iter()
        .find(|message| message.role == "assistant")
        .expect("reply");
    assert_eq!(reply.bot_id.as_deref(), Some("rivet"));
}

#[tokio::test]
async fn a_bot_model_falls_back_to_its_dm_session_meta() {
    let tmp = Tmp::new("bot-model-meta");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(MockHarness::script(text_reply("bot-reply", "ok")));
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    {
        let mut state = engine.lock();
        put_chat(
            &mut state.store,
            DEVICE,
            "rivet-dm",
            DEVICE,
            0,
            false,
            "idle",
        );
        // Only the session meta knows the pick; the registry row stays empty.
        state
            .store
            .registry()
            .set_chat_model("rivet-dm", "", "")
            .expect("empty registry pick");
        state
            .store
            .session("rivet-dm")
            .expect("bot session")
            .set_options("mock-meta", "low")
            .expect("bot options");
        state.dirty = true;
    }
    write_bots(
        &tmp.path().join("profile"),
        &[("rivet", "Rivet", Some("rivet-dm"))],
    );

    engine
        .queue_command(&chat, send("@Rivet find the bug"))
        .expect("send");
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(harness.bot().as_deref(), Some("rivet"));
    assert_eq!(harness.model(), "mock-meta");
    assert_eq!(harness.reasoning().as_deref(), Some("low"));
}

#[tokio::test]
async fn the_main_agent_never_brings_bots_in_unasked() {
    let tmp = Tmp::new("bot-unasked");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(
        MockHarness::script(text_reply("main-reply", "@Rivet can you take this?"))
            .with_bot_script("rivet", text_reply("rivet-reply", "On it.")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bot(&tmp.path().join("profile"), "rivet", "Rivet");

    engine
        .queue_command(&chat, send("fix these three files in parallel"))
        .expect("send");
    until(&engine, || harness.runs() == 1).await;
    until(&engine, || {
        engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert_eq!(harness.runs(), 1, "the reply's @Rivet started no bot");
    assert_eq!(
        harness.main_available_bots(),
        None,
        "no roster when the user didn't ask for bots"
    );
    assert_eq!(harness.bot(), None);
}

#[tokio::test]
async fn a_completed_main_reply_handoffs_its_mention_to_the_bot() {
    let tmp = Tmp::new("bot-handoff");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(
        MockHarness::script(text_reply("main-reply", "@Rivet Hi."))
            .with_bot_script("rivet", text_reply("rivet-reply", "Hi Kevin.")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bot(&tmp.path().join("profile"), "rivet", "Rivet");

    engine
        .queue_command(&chat, send("can you say hi to @Rivet"))
        .expect("send");
    until(&engine, || harness.runs() == 2).await;
    until(&engine, || {
        engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;

    let roster = harness
        .main_available_bots()
        .expect("main agent knows the bots");
    assert!(roster.contains("@Rivet"), "{roster}");
    assert_eq!(harness.bot().as_deref(), Some("rivet"));
    assert!(
        harness.initial_text().contains("@Rivet Hi."),
        "the handoff prompt carries the addressing message"
    );
    assert_eq!(
        harness.available_bots(),
        None,
        "a bot never sees itself in its own roster"
    );
    let context = harness.chat_context().expect("bot context");
    assert!(context.contains("Main agent: @Rivet Hi."), "{context}");
    assert!(
        context.contains("User: can you say hi to @Rivet"),
        "{context}"
    );

    let state = engine.lock();
    let view = state.store.session(&chat).expect("session").view();
    let replies: Vec<_> = view
        .messages
        .iter()
        .filter(|message| message.role == "assistant")
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0].bot_id, None);
    assert_eq!(replies[0].text, "@Rivet Hi.");
    assert_eq!(replies[1].bot_id.as_deref(), Some("rivet"));
    assert_eq!(replies[1].text, "Hi Kevin.");
}

#[tokio::test]
async fn tagged_bot_can_pass_without_a_chat_bubble() {
    for (prompt, expected_runs) in [
        ("@Scout, no reply needed.", 1),
        ("Mention @Scout in passing.", 2),
    ] {
        let tmp = Tmp::new("bot-pass");
        let clock = Arc::new(ManualClock::new(0));
        let bot_reply = vec![
            Step::Emit(AgentEvent::Reasoning {
                message_id: "pass".into(),
                part_id: "reasoning".into(),
                delta: "I'm only being mentioned.".into(),
                subagent: None,
            }),
            Step::Emit(AgentEvent::Text {
                message_id: "pass".into(),
                part_id: "text".into(),
                delta: "<no_".into(),
                subagent: None,
            }),
            Step::Emit(AgentEvent::Usage {
                usage: Default::default(),
            }),
            Step::Emit(AgentEvent::Text {
                message_id: "pass".into(),
                part_id: "text".into(),
                delta: "reply/>\n".into(),
                subagent: None,
            }),
            Step::Emit(AgentEvent::Done {
                status: TurnStatus::Completed {},
            }),
        ];
        let harness = Arc::new(
            MockHarness::script(text_reply("main", "That's a task for @Scout next week."))
                .with_bot_script("scout", bot_reply),
        );
        let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
        let chat = chat(&engine);
        write_bot(&tmp.path().join("profile"), "scout", "Scout");

        engine.queue_command(&chat, send(prompt)).expect("send");
        until(&engine, || {
            harness.runs() == expected_runs && engine.chat_status(&chat).as_deref() == Some("idle")
        })
        .await;

        let state = engine.lock();
        let view = state.store.session(&chat).expect("session").view();
        let replies: Vec<_> = view
            .messages
            .iter()
            .filter(|message| message.role == "assistant")
            .collect();
        assert_eq!(replies.len(), expected_runs - 1);
        assert!(replies.iter().all(|message| message.bot_id.is_none()));
    }
}

#[tokio::test]
async fn a_handoff_reads_a_mention_from_any_assistant_message_in_the_turn() {
    let tmp = Tmp::new("bot-handoff-multipart");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(
        MockHarness::script(vec![
            Step::Emit(AgentEvent::Text {
                message_id: "main-1".to_string(),
                part_id: "p".to_string(),
                delta: "@Rivet Hi.".to_string(),
                subagent: None,
            }),
            Step::Emit(AgentEvent::Text {
                message_id: "main-2".to_string(),
                part_id: "p".to_string(),
                delta: "Done.".to_string(),
                subagent: None,
            }),
            Step::Emit(AgentEvent::Done {
                status: TurnStatus::Completed {},
            }),
        ])
        .with_bot_script("rivet", text_reply("rivet-reply", "Hi Kevin.")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bot(&tmp.path().join("profile"), "rivet", "Rivet");

    engine
        .queue_command(&chat, send("say hi to rivet"))
        .expect("send");
    until(&engine, || harness.runs() == 2).await;
    until(&engine, || {
        engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;

    assert_eq!(harness.bot().as_deref(), Some("rivet"));
    assert!(
        harness.initial_text().contains("@Rivet Hi."),
        "the mention need not be in the turn's last assistant message"
    );
}

#[tokio::test]
async fn a_bot_mentioning_itself_does_not_start_another_turn() {
    let tmp = Tmp::new("bot-self-mention");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(
        MockHarness::script(text_reply("main-reply", "@Rivet Hi."))
            .with_bot_script("rivet", text_reply("rivet-reply", "@Rivet again.")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bot(&tmp.path().join("profile"), "rivet", "Rivet");

    engine
        .queue_command(&chat, send("ask the bots to say hi"))
        .expect("send");
    until(&engine, || harness.runs() == 2).await;
    until(&engine, || {
        engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;
    for _ in 0..8 {
        engine.drive().await;
    }
    assert_eq!(harness.runs(), 2, "self-mentions never self-trigger");
}

#[tokio::test]
async fn bot_mentions_stop_at_the_hop_cap() {
    let tmp = Tmp::new("bot-hop-cap");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(
        MockHarness::script(text_reply("main-reply", "@Rivet Hi."))
            .with_bot_script("rivet", text_reply("rivet-reply", "@Scalpel take it."))
            .with_bot_script("scalpel", text_reply("scalpel-reply", "@Rivet again.")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bots(
        &tmp.path().join("profile"),
        &[("rivet", "Rivet", None), ("scalpel", "Scalpel", None)],
    );

    engine
        .queue_command(&chat, send("start the chain with the bot team"))
        .expect("send");
    until(&engine, || harness.runs() == 3).await;
    until(&engine, || {
        engine.chat_status(&chat).as_deref() == Some("idle")
    })
    .await;
    for _ in 0..8 {
        engine.drive().await;
    }
    assert_eq!(harness.runs(), 3, "the third hop must not start");
    let context = harness.chat_context().expect("scalpel context");
    assert!(context.contains("Main agent: @Rivet Hi."), "{context}");
    assert!(context.contains("Rivet: @Scalpel take it."), "{context}");

    let state = engine.lock();
    let view = state.store.session(&chat).expect("session").view();
    let bots: Vec<_> = view
        .messages
        .iter()
        .filter(|message| message.role == "assistant")
        .filter_map(|message| message.bot_id.as_deref())
        .collect();
    assert_eq!(bots, ["rivet", "scalpel"]);
}

#[tokio::test]
async fn an_unavailable_bot_target_leaves_a_visible_error_and_no_run() {
    let tmp = Tmp::new("tagged-bot-missing");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bot(&tmp.path().join("profile"), "rivet", "Rivet");

    for target in [keel_proto::bots::DR_KEELEE_ID, "nobody"] {
        engine
            .queue_command(&chat, send_to("hello", target))
            .expect("send is answered with an error row");
    }
    // A picked target is authoritative. Text that happens to mention a real
    // bot must not rescue an unknown explicit target.
    engine
        .queue_command(&chat, send_to("@Rivet hello", "nobody"))
        .expect("send is answered with an error row");
    assert_eq!(harness.runs(), 0, "no bot or main run may start");

    let state = engine.lock();
    let view = state.store.session(&chat).expect("session").view();
    let users = view
        .messages
        .iter()
        .filter(|message| message.role == "user")
        .count();
    assert_eq!(users, 3, "the user's messages stay visible");
    let errors = view
        .messages
        .iter()
        .filter(|message| message.role == "error")
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 3);
    for error in errors {
        assert!(error.text.contains("not available here"), "{}", error.text);
    }
    assert!(
        view.commands
            .iter()
            .all(|command| command.outcome.as_deref() == Some("error"))
    );
}

#[tokio::test]
async fn shared_chat_hands_missed_turns_to_the_next_participant() {
    let tmp = Tmp::new("shared-context");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(MockHarness::echo());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat_id = chat(&engine);
    write_bot(&tmp.path().join("profile"), "scout", "Scout");

    // Main answers first.
    engine
        .queue_command(&chat_id, send("hi main"))
        .expect("main");
    until(&engine, || harness.runs() == 1).await;
    until(&engine, || {
        engine.chat_status(&chat_id).as_deref() == Some("idle")
    })
    .await;
    engine.testing_put_bot_native(&chat_id, "scout", "/tmp/scout.jsonl");

    // The tagged bot gets the main turn it missed, but not its own prompt.
    engine
        .queue_command(&chat_id, send_to("scout this", "scout"))
        .expect("bot");
    until(&engine, || harness.runs() == 2).await;
    let context = harness.chat_context().expect("bot context");
    assert!(context.contains("User: hi main"), "{context}");
    assert!(context.contains("Main agent: ok"), "{context}");
    assert!(!context.contains("scout this"), "{context}");

    // And a main turn after a bot reply gets the bot's reply.
    let scripted = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::Text {
            message_id: "bot-reply".to_string(),
            part_id: "p".to_string(),
            delta: "found it".to_string(),
            subagent: None,
        }),
        Step::Emit(AgentEvent::Done {
            status: TurnStatus::Completed {},
        }),
    ]));
    let tmp = Tmp::new("shared-context-main");
    let clock = Arc::new(ManualClock::new(0));
    let engine = open_engine(&tmp, &clock, &scripted, COMPACTION_BYTES);
    let chat_id = chat(&engine);
    write_bot(&tmp.path().join("profile"), "scout", "Scout");
    engine
        .queue_command(&chat_id, send_to("find it", "scout"))
        .expect("bot first");
    until(&engine, || scripted.runs() == 1).await;
    until(&engine, || {
        engine.chat_status(&chat_id).as_deref() == Some("idle")
    })
    .await;
    engine
        .queue_command(&chat_id, send("now main"))
        .expect("main");
    until(&engine, || scripted.runs() == 2).await;
    let context = scripted.chat_context().expect("main context");
    assert!(context.contains("User: find it"), "{context}");
    assert!(context.contains("Scout: found it"), "{context}");
    assert!(!context.contains("now main"), "{context}");
}

#[tokio::test]
async fn shutdown_stops_live_runs_evicts_harnesses_and_leaves_chats_idle() {
    struct EvictHarness {
        inner: Arc<MockHarness>,
        evicts: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl keel_harness::Harness for EvictHarness {
        fn id(&self) -> HarnessId {
            self.inner.id()
        }
        fn display_name(&self) -> &str {
            self.inner.display_name()
        }
        fn installed(&self) -> bool {
            self.inner.installed()
        }
        fn executable(&self) -> Option<std::path::PathBuf> {
            self.inner.executable()
        }
        fn version(&self) -> &str {
            self.inner.version()
        }
        async fn models(&self) -> Result<Vec<keel_harness::Model>, keel_harness::HarnessError> {
            self.inner.models().await
        }
        async fn reasoning_levels(
            &self,
            model: &keel_harness::ModelId,
        ) -> Result<Vec<keel_harness::ReasoningLevel>, keel_harness::HarnessError> {
            self.inner.reasoning_levels(model).await
        }
        fn evict_all(&self) {
            self.evicts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        async fn run(
            &self,
            spec: keel_harness::SessionSpec,
            controls: keel_harness::RunControls,
        ) -> Result<
            std::pin::Pin<
                Box<
                    dyn futures::Stream<Item = Result<AgentEvent, keel_harness::HarnessError>>
                        + Send,
                >,
            >,
            keel_harness::HarnessError,
        > {
            self.inner.run(spec, controls).await
        }
    }

    let tmp = Tmp::new("engine-shutdown");
    let clock = Arc::new(ManualClock::new(10_000));
    let inner = Arc::new(MockHarness::script(vec![
        Step::Emit(AgentEvent::ToolStarted {
            tool_id: "t-open".to_string(),
            name: "bash".to_string(),
            input_bytes: 4,
            detail: "sleep 60".to_string(),
            label: String::new(),
            subagent: None,
            kind: Some("execute".to_string()),
        }),
        Step::Wait,
    ]));
    let harness = Arc::new(EvictHarness {
        inner,
        evicts: std::sync::atomic::AtomicUsize::new(0),
    });
    let store = DocsStore::open(tmp.path().join("profile")).expect("store");
    let engine = Engine::open(EngineConfig {
        store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock: clock.clone(),
        harnesses: vec![harness.clone()],
        compaction_bytes: COMPACTION_BYTES,
    });
    let chat_id = chat(&engine);
    let (outbound, mut rx) = Outbound::pair();
    let sub_req = RpcRequest {
        id: "s1".into(),
        method: "subscribe_chat".into(),
        params: json!({ "chat_id": chat_id }),
    };
    assert!(engine.handle(&sub_req, &outbound).is_some());

    engine.queue_command(&chat_id, send("run")).expect("send");
    until(&engine, || {
        let state = engine.lock();
        state.live.contains_key(&chat_id)
            && state.store.session(&chat_id).is_some_and(|doc| {
                doc.view().messages.iter().any(|m| {
                    m.parts
                        .iter()
                        .any(|p| matches!(p, PartView::Tool(row) if row.tool_id == "t-open"))
                })
            })
    })
    .await;

    let browser_sock = crate::compute_data_dir(&tmp.path().join("profile")).join("browser.sock");
    std::fs::write(&browser_sock, b"").expect("create dummy sock");

    // Calling shutdown multiple times is idempotent and waits cleanly.
    engine.shutdown();
    engine.shutdown();

    assert_eq!(
        harness.evicts.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "shutdown should evict harnesses exactly once"
    );
    assert_eq!(engine.live_runs(), 0);
    assert_eq!(engine.chat_status(&chat_id).as_deref(), Some("idle"));
    assert!(
        !browser_sock.exists(),
        "browser.sock should be removed on shutdown"
    );

    let view = engine
        .lock()
        .store
        .session(&chat_id)
        .expect("session")
        .view();
    let tool_status = view
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .find_map(|p| match p {
            PartView::Tool(row) if row.tool_id == "t-open" => Some(row.state.clone()),
            _ => None,
        });
    assert_eq!(tool_status.as_deref(), Some("cancelled"));

    let mut saw_stream_closed = false;
    while let Ok(frame) = rx.try_recv() {
        let val: Value = serde_json::from_str(&frame).expect("stream json");
        if val["event"]["type"] == "stream_closed" && val["event"]["reason"] == "shutdown" {
            saw_stream_closed = true;
        }
    }
    assert!(saw_stream_closed, "subscribers must receive stream_closed");

    // Reopening from disk must NOT trigger aborted recovery for a cleanly shut-down chat.
    drop(outbound);
    drop(rx);
    drop(engine);
    let reopened_store = DocsStore::open(tmp.path().join("profile")).expect("reopen store");
    let reopened = Engine::open(EngineConfig {
        store: reopened_store,
        device_id: DEVICE.to_string(),
        scope: "local".to_string(),
        clock,
        harnesses: vec![harness],
        compaction_bytes: COMPACTION_BYTES,
    });
    assert_eq!(reopened.chat_status(&chat_id).as_deref(), Some("idle"));
}

#[test]
fn mcp_server_params_parse_both_transports_and_reject_bad_shapes() {
    let stdio = super::mcp_server_from_params(&json!({
        "name": " GitHub ",
        "transport": {
            "type": "stdio",
            "command": "npx",
            "args": ["-y", "server"],
            "env": { "TOKEN": "" }
        },
        "tools": ["list_issues"]
    }))
    .expect("stdio");
    assert_eq!(stdio.name, "GitHub");
    assert!(stdio.id.is_empty());
    assert!(stdio.enabled);
    assert_eq!(
        stdio.tools.as_deref(),
        Some(&["list_issues".to_string()][..])
    );
    assert!(matches!(
        stdio.transport,
        keel_harness::McpTransport::Stdio { ref args, .. } if args.len() == 2
    ));

    let http = super::mcp_server_from_params(&json!({
        "id": "remote",
        "name": "Remote",
        "enabled": false,
        "startup_timeout_ms": 5000,
        "transport": { "type": "http", "url": "https://a.test/mcp" }
    }))
    .expect("http");
    assert_eq!(http.id, "remote");
    assert!(!http.enabled);
    assert_eq!(http.startup_timeout_ms, Some(5000));

    assert!(
        super::mcp_server_from_params(&json!({ "transport": { "type": "stdio", "command": "x" } }))
            .is_err()
    );
    let err = super::mcp_server_from_params(&json!({
        "name": "x",
        "transport": { "type": "smoke-signal", "secret": "sekrit" }
    }))
    .unwrap_err();
    assert!(!err.contains("sekrit"), "{err}");
}

#[test]
fn mcp_rpcs_need_keels_harness() {
    let tmp = Tmp::new("mcp");
    let clock = Arc::new(ManualClock::new(1_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, 1 << 20);
    for reply in [
        engine.rpc_mcp_servers("a"),
        engine.rpc_set_mcp_server(
            "b",
            &json!({ "name": "x", "transport": { "type": "stdio", "command": "x" } }),
        ),
        engine.rpc_probe_mcp_server(
            "c",
            &json!({ "name": "x", "transport": { "type": "stdio", "command": "x" } }),
        ),
        engine.rpc_remove_mcp_server("d", &json!({ "id": "x" })),
        engine.rpc_set_mcp_server_enabled("e", &json!({ "id": "x", "enabled": true })),
    ] {
        assert!(reply.contains("Keel's harness is not available"), "{reply}");
    }
    let reply = engine.rpc_set_mcp_server_enabled("f", &json!({ "id": "x" }));
    assert!(reply.contains("enabled must be"), "{reply}");
}

#[tokio::test]
async fn automation_runs_bypass_permissions_and_never_plan() {
    use keel_proto::automations::{
        AutomationConfig, AutomationExecution, AutomationExecutionMode, AutomationSchedule,
        AutomationTriggerKind,
    };
    let tmp = Tmp::new("automation-bypass");
    let clock = Arc::new(ManualClock::new(0));
    let harness = Arc::new(MockHarness::echo().with_all_permissions());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    fs::create_dir_all("/tmp/keel-work").expect("work dir");

    // A stored automation from before: Read-only mode, no permission set.
    let mut config = AutomationConfig {
        teammate_id: None,
        schema: 1,
        id: "digest".into(),
        name: "Digest".into(),
        enabled: true,
        space_id: String::new(),
        cwd: "/tmp/keel-work".into(),
        prompt: "summarize".into(),
        skills: Vec::new(),
        harness: "mock".into(),
        model: "mock".into(),
        reasoning: String::new(),
        schedule: AutomationSchedule::default(),
        execution: AutomationExecution {
            mode: AutomationExecutionMode::ReadOnly,
            permission: String::new(),
            ..Default::default()
        },
        created_at: 0,
        updated_at: 0,
    };
    let (chat_id, _run) = engine
        .trigger_automation_run(&config, AutomationTriggerKind::Manual)
        .expect("run");
    until(&engine, || harness.runs() == 1).await;
    assert_eq!(harness.permission(), PermissionMode::FullAccess);
    assert!(!harness.plan_mode());
    until(&engine, || {
        engine.chat_status(&chat_id).as_deref() == Some("idle")
    })
    .await;
    config.teammate_id = Some("scout".into());
    assert!(engine.trigger_automation_run(&config, AutomationTriggerKind::Manual).is_err());
    write_bot(&tmp.path().join("profile"), "scout", "Scout");
    config.cwd = tmp.path().join("missing-routine-folder").display().to_string();
    assert!(engine.trigger_automation_run(&config, AutomationTriggerKind::Manual).is_err());
    config.cwd = tmp.path().display().to_string();
    engine.trigger_automation_run(&config, AutomationTriggerKind::Manual).unwrap();
    until(&engine, || harness.runs() == 2).await;
    assert_eq!(harness.bot().as_deref(), Some("scout"));
    assert_eq!(harness.permission(), PermissionMode::Ask);
    assert!(!harness.allow_external_paths());

}

/// Queue through the same validated stage used by the native RPC, without
/// starting a real harness or creating a Design Frames board.
fn stage_frame_for_test(engine: &Engine, chat: &str, run: &str, id: u64, name: &str) -> Value {
    use super::browser::frames::{FrameLease, FrameOrigin};
    use keel_proto::design_frames::FrameOp;

    let (outbound, _rx) = Outbound::pair();
    let lease = FrameLease {
        origin: FrameOrigin {
            chat: chat.into(),
            run: run.into(),
            confirm: false,
        },
        op: FrameOp::Reference,
        frame_id: Some(id),
        outbound,
    };
    engine
        .queue_frame_reference(
            &mut engine.lock(),
            &lease,
            &json!({
                "frame":{"id":id,"name":name,"x":-42.,"y":65.,"board_chat_id":"untrusted-other-chat"},
            "width":1440.,"height":1280.
            }),
        )
        .unwrap()
}

fn local_frame_turn(engine: &Engine, chat: &str, now: i64) -> String {
    let mut state = engine.lock();
    let doc = state.store.session(chat).unwrap();
    doc.append_command(DEVICE, DEVICE, &send("Make a frame"), now)
        .unwrap();
    let command = doc.view().commands.last().unwrap().clone();
    engine
        .begin_run(&mut state, chat, &command, now)
        .unwrap()
        .run_id
}

fn engine_frame_event(engine: &Engine, chat: &str, run: &str, event: AgentEvent) {
    engine.apply(super::RunEvent::Agent {
        chat_id: chat.into(),
        run_id: run.into(),
        event,
    });
}

fn emitted_frame_ids(parts: &[PartView]) -> Vec<(u64, String)> {
    parts
        .iter()
        .filter_map(|part| {
            let PartView::Ui { spec, .. } = part else {
                return None;
            };
            let json: Value = serde_json::from_str(spec).unwrap();
            if json["component"] != "design_frame" {
                return None;
            }
            Some((
                json["frame"]["id"].as_u64().unwrap(),
                json["frame"]["name"].as_str().unwrap().into(),
            ))
        })
        .collect()
}

#[tokio::test]
async fn teammate_images_publish_only_after_successful_completion() {
    for complete in [false, true] {
        let tmp = Tmp::new("teammate-image-gate");
        let clock = Arc::new(ManualClock::new(5000));
        let harness = Arc::new(MockHarness::silent().with_all_permissions());
        let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
        let chat = engine.create_chat(tmp.path().to_str().unwrap(), "mock", "mock").unwrap();
        write_bot(&tmp.path().join("profile"), "scout", "Scout");
        let doc = engine.ensure_session(&chat).unwrap();
        doc.append_command(DEVICE, DEVICE, &send_to("draw", "scout"), 5000).unwrap();
        let command = doc.view().commands.last().unwrap().clone();
        let run = engine.begin_run(&mut engine.lock(), &chat, &command, 5000).unwrap().run_id;
        fs::write(tmp.path().join("final.svg"), "<svg/>").unwrap();
        let spec = json!({"component":"images","paths":["final.svg"]});
        engine.store_acp_card(&chat, &run, &spec).unwrap();
        let published = || doc.view().messages.iter().flat_map(|m| &m.parts)
            .any(|p| matches!(p, PartView::Ui { spec, .. }
                if serde_json::from_str::<Value>(spec).unwrap()["component"] == "images"));
        assert!(!published());
        let status = if complete { TurnStatus::Completed {} } else { TurnStatus::Interrupted {} };
        engine_frame_event(&engine, &chat, &run, AgentEvent::Done { status });
        assert_eq!(published(), complete);
    }
}

#[tokio::test]
async fn design_frame_tags_publish_only_after_done_and_after_final_prose() {
    let tmp = Tmp::new("frame-tag-turn");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = engine
        .create_chat(tmp.path().to_str().unwrap(), "mock", "mock")
        .unwrap();
    let (outbound, mut receive) = Outbound::pair();
    engine.rpc_subscribe_chat("test", &json!({"chat_id":chat}), &outbound);
    let run = local_frame_turn(&engine, &chat, 5_000);
    let doc = engine.ensure_session(&chat).unwrap();

    let before = doc.view().messages;
    let queued = stage_frame_for_test(&engine, &chat, &run, 21, "Before rename");
    assert_eq!(queued["tag_queued"], true);
    assert!(queued.get("tag_shown").is_none());
    assert!(
        queued["frame"].get("board_chat_id").is_none(),
        "queued tool results must stay unscoped"
    );
    assert_eq!(
        doc.view().messages,
        before,
        "referencing a frame does not allocate an assistant message"
    );
    engine_frame_event(
        &engine,
        &chat,
        &run,
        AgentEvent::Text {
            message_id: "draft".into(),
            part_id: "text".into(),
            delta: "The preliminary sketch.".into(),
            subagent: None,
        },
    );
    let _ = stage_frame_for_test(&engine, &chat, &run, 22, "Mobile");
    let _ = stage_frame_for_test(&engine, &chat, &run, 21, "Desktop");
    engine_frame_event(
        &engine,
        &chat,
        &run,
        AgentEvent::Text {
            message_id: "final".into(),
            part_id: "text".into(),
            delta: "Here are the final designs.".into(),
            subagent: None,
        },
    );
    engine_frame_event(
        &engine,
        &chat,
        &run,
        AgentEvent::Reasoning {
            message_id: "reasoning-after".into(),
            part_id: "thinking".into(),
            delta: "Internal housekeeping.".into(),
            subagent: None,
        },
    );

    assert!(
        doc.view()
            .messages
            .iter()
            .all(|m| emitted_frame_ids(&m.parts).is_empty())
    );
    let live_frames: Vec<_> = std::iter::from_fn(|| receive.try_recv().ok()).collect();
    assert!(
        live_frames
            .iter()
            .all(|wire| !wire.contains("design-frame-21") && !wire.contains("design-frame-22"))
    );

    engine_frame_event(
        &engine,
        &chat,
        &run,
        AgentEvent::Done {
            status: TurnStatus::Completed {},
        },
    );
    assert_eq!(engine.live_runs(), 0);
    let view = doc.view();
    let prose = view
        .messages
        .iter()
        .find(|m| m.text == "Here are the final designs.")
        .unwrap();
    assert!(
        matches!(&prose.parts[0], PartView::Text { body,.. } if body == "Here are the final designs.")
    );
    assert_eq!(
        emitted_frame_ids(&prose.parts[1..]),
        vec![(21, "Desktop".into()), (22, "Mobile".into())]
    );
    assert!(
        view.messages
            .iter()
            .filter(|m| m.id != prose.id)
            .all(|m| emitted_frame_ids(&m.parts).is_empty())
    );

    let frames: Vec<_> = std::iter::from_fn(|| receive.try_recv().ok())
        .map(|wire| serde_json::from_str::<Value>(&wire).unwrap())
        .collect();
    let done = frames
        .iter()
        .position(|item| item["event"]["agent_event"]["type"] == "done")
        .unwrap();
    let published = frames
        .iter()
        .position(|item| item.to_string().contains("design-frame-21"))
        .unwrap();
    assert!(
        done < published,
        "clients see the Done event before native frame parts"
    );
    assert!(
        frames[published].to_string().contains("design-frame-22"),
        "publish the ordered group in one mirror update"
    );
}

#[tokio::test]
async fn unfinished_interrupted_errored_and_watchdog_turns_never_publish_staged_frames() {
    let tmp = Tmp::new("frame-tag-discard");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = engine
        .create_chat(tmp.path().to_str().unwrap(), "mock", "mock")
        .unwrap();
    let doc = engine.ensure_session(&chat).unwrap();
    for scenario in [
        "interrupted",
        "errored",
        "closed",
        "stopped-before-completed",
        "watchdog-before-completed",
    ] {
        let run = local_frame_turn(&engine, &chat, 5_000);
        let _ = stage_frame_for_test(&engine, &chat, &run, 8, scenario);
        match scenario {
            "closed" => engine.apply(super::RunEvent::Closed {
                chat_id: chat.clone(),
                run_id: run.clone(),
            }),
            "interrupted" => engine_frame_event(
                &engine,
                &chat,
                &run,
                AgentEvent::Done {
                    status: TurnStatus::Interrupted {},
                },
            ),
            "errored" => engine_frame_event(
                &engine,
                &chat,
                &run,
                AgentEvent::Done {
                    status: TurnStatus::Errored {
                        message: "failed".into(),
                    },
                },
            ),
            _ => {
                {
                    let mut state = engine.lock();
                    let live = state.live_run_mut(&chat, &run).unwrap();
                    live.interrupt_sent = scenario == "stopped-before-completed";
                    live.watchdog = scenario == "watchdog-before-completed";
                }
                engine_frame_event(
                    &engine,
                    &chat,
                    &run,
                    AgentEvent::Done {
                        status: TurnStatus::Completed {},
                    },
                );
            }
        }
        assert_eq!(engine.live_runs(), 0);
        assert!(
            doc.view()
                .messages
                .iter()
                .all(|m| emitted_frame_ids(&m.parts).is_empty()),
            "{scenario}"
        );
    }

    let run = local_frame_turn(&engine, &chat, 5_000);
    let _ = stage_frame_for_test(&engine, &chat, &run, 9, "Reference only");
    engine_frame_event(
        &engine,
        &chat,
        &run,
        AgentEvent::Done {
            status: TurnStatus::Completed {},
        },
    );
    let messages = doc.view().messages;
    assert_eq!(
        emitted_frame_ids(&messages.last().unwrap().parts),
        vec![(9, "Reference only".into())],
        "an otherwise empty successful turn still publishes its tag"
    );
}

#[tokio::test]
async fn identical_layer_ids_in_two_chats_get_distinct_trusted_board_scopes() {
    use keel_proto::design_frames::FrameRef;
    let tmp = Tmp::new("frame-chat-scopes");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let mut frame_refs = Vec::new();
    for name in ["First board", "Second board"] {
        let chat = engine
            .create_chat(tmp.path().to_str().unwrap(), "mock", "mock")
            .unwrap();
        let run = local_frame_turn(&engine, &chat, 5_000);
        let ack = stage_frame_for_test(&engine, &chat, &run, 21, name);
        assert!(ack["frame"].get("board_chat_id").is_none());
        engine_frame_event(
            &engine,
            &chat,
            &run,
            AgentEvent::Done {
                status: TurnStatus::Completed {},
            },
        );
        let doc = engine.ensure_session(&chat).unwrap();
        let view = doc.view();
        let stored = view
            .messages
            .last()
            .unwrap()
            .parts
            .iter()
            .find_map(|part| match part {
                PartView::Ui { spec, .. } => Some(serde_json::from_str::<Value>(spec).unwrap()),
                _ => None,
            })
            .unwrap();
        let frame: FrameRef = serde_json::from_value(stored["frame"].clone()).unwrap();
        assert_eq!(frame.id, 21);
        assert_eq!(frame.name, name);
        assert!(frame.belongs_to_chat(&chat));
        assert!(!frame.belongs_to_chat("untrusted-other-chat"));
        frame_refs.push((chat, frame));
    }
    assert!(!frame_refs[0].1.belongs_to_chat(&frame_refs[1].0));
    assert!(!frame_refs[1].1.belongs_to_chat(&frame_refs[0].0));
}

#[tokio::test]
async fn incomplete_turn_settles_only_its_provisional_tool_rows_and_drops_frame_links() {
    let tmp = Tmp::new("incomplete-turn-scope");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = engine
        .create_chat(tmp.path().to_str().unwrap(), "mock", "mock")
        .unwrap();
    let cut = local_frame_turn(&engine, &chat, 5_000);
    let parallel = local_frame_turn(&engine, &chat, 5_001);
    assert_ne!(cut, parallel);
    for (run, id) in [(&cut, "unconfirmed"), (&parallel, "parallel")] {
        engine_frame_event(
            &engine,
            &chat,
            run,
            AgentEvent::ToolLabel {
                tool_id: id.into(),
                label: "Reading a fixture".into(),
                subagent: None,
            },
        );
    }
    let _pending = stage_frame_for_test(&engine, &chat, &cut, 41, "Unfinished frame");
    engine_frame_event(
        &engine,
        &chat,
        &cut,
        AgentEvent::Text {
            message_id: "partial".into(),
            part_id: "text".into(),
            delta: "Partial fixture evidence.".into(),
            subagent: None,
        },
    );
    engine_frame_event(
        &engine,
        &chat,
        &cut,
        AgentEvent::Done {
            status: TurnStatus::Errored {
                message: "The model reached its response length limit.".into(),
            },
        },
    );
    let snapshot = engine.ensure_session(&chat).unwrap().view();
    let tool_rows: Vec<_> = snapshot
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|part| match part {
            PartView::Tool(tool) => Some((tool.tool_id.as_str(), tool.state.as_str())),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.contains(&("unconfirmed", "cancelled")),
        "{tool_rows:?}"
    );
    assert!(
        tool_rows.contains(&("parallel", "running")),
        "{tool_rows:?}"
    );
    assert!(
        snapshot
            .messages
            .iter()
            .all(|m| emitted_frame_ids(&m.parts).is_empty())
    );
    assert!(
        snapshot
            .messages
            .iter()
            .any(|m| m.text == "Partial fixture evidence.")
    );
}

#[tokio::test]
async fn tool_outcomes_attach_once_after_done_and_stay_in_the_originating_chat() {
    use keel_proto::ToolOutcomeCounts;

    let tmp = Tmp::new("native-tool-outcomes");
    let clock = Arc::new(ManualClock::new(5_000));
    let harness = Arc::new(MockHarness::silent());
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let cwd = tmp.path().to_str().unwrap();
    let a = engine.create_chat(cwd, "mock", "mock").unwrap();
    let b = engine.create_chat(cwd, "mock", "mock").unwrap();
    let a_run = local_frame_turn(&engine, &a, 5_000);
    let b_run = local_frame_turn(&engine, &b, 5_000);
    let (outbound, mut rx) = Outbound::pair();
    engine.rpc_subscribe_chat("fixture", &json!({"chat_id": a}), &outbound);

    let rows = |engine: &Engine, chat: &str| {
        engine
            .ensure_session(chat)
            .unwrap()
            .view()
            .messages
            .iter()
            .flat_map(|message| {
                message
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        PartView::ToolOutcomeSummary(counts) => {
                            Some((message.text.clone(), *counts))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let counts = ToolOutcomeCounts {
        completed: 2,
        failed: 1,
        unknown: 3,
        verification: keel_proto::VerificationCounts {
            zero: 1,
            stale: 2,
            ..Default::default()
        },
    };
    let final_event = AgentEvent::Done {
        status: TurnStatus::Completed {},
    };
    for message in ["a-opening", "a-recap"] {
        engine_frame_event(
            &engine,
            &a,
            &a_run,
            AgentEvent::Text {
                message_id: message.into(),
                part_id: "text".into(),
                delta: message.into(),
                subagent: None,
            },
        );
    }
    for _ in 0..2 {
        engine_frame_event(
            &engine,
            &a,
            &a_run,
            AgentEvent::ToolOutcomeSummary {
                completed: counts.completed,
                failed: counts.failed,
                unknown: counts.unknown,
                verification: counts.verification,
            },
        );
    }
    assert!(rows(&engine, &a).is_empty());
    assert!(rows(&engine, &b).is_empty());
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok())
            .all(|wire| !wire.contains("tool_outcome_summary"))
    );
    engine_frame_event(&engine, &b, &b_run, final_event.clone());
    assert!(
        rows(&engine, &a).is_empty(),
        "another chat's Done cannot publish A"
    );
    assert!(
        rows(&engine, &b).is_empty(),
        "a turn without a receipt gets no footer"
    );
    engine_frame_event(&engine, &a, &a_run, final_event.clone());
    assert_eq!(rows(&engine, &a), [("a-recap".to_string(), counts)]);
    let wire: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        wire.iter()
            .position(|w| w.contains(r#""type":"done""#))
            .unwrap()
            < wire
                .iter()
                .position(|w| w.contains(r#""kind":"tool_outcome_summary""#))
                .unwrap()
    );

    let next = local_frame_turn(&engine, &a, 5_000);
    engine_frame_event(&engine, &a, &next, final_event);
    assert_eq!(rows(&engine, &a), [("a-recap".to_string(), counts)]);
    drop(engine);

    let reopened = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    assert_eq!(rows(&reopened, &a), [("a-recap".to_string(), counts)]);
    assert!(rows(&reopened, &b).is_empty());
}

#[tokio::test]
async fn parallel_teammates_isolate_approvals_and_keep_both_handoffs() {
    let tmp = Tmp::new("team-approvals");
    let clock = Arc::new(ManualClock::new(0));
    let request = |message: &str, text: &str| {
        let mut steps = vec![
            Step::Emit(AgentEvent::Question {
                id: "perm-1".into(),
                questions: vec![UserInputQuestion {
                    id: "perm-1".into(),
                    kind: QuestionKind::Confirm,
                    prompt: "Allow edit?".into(),
                    options: vec![],
                    required: true,
                    header: None,
                    context: None,
                    tool: None,
                    multi: false,
                    other: false,
                }],
                subagent: None,
            }),
            Step::Wait,
        ];
        steps.extend(text_reply(message, text));
        steps
    };
    let harness = Arc::new(
        MockHarness::script(text_reply("fallback", "unused"))
            .with_bot_script("scout", request("a", "@Echo verify A"))
            .with_bot_script("rivet", request("b", "@Echo verify B"))
            .with_bot_script("echo", text_reply("c", "Both checked")),
    );
    let engine = open_engine(&tmp, &clock, &harness, COMPACTION_BYTES);
    let chat = chat(&engine);
    write_bots(&tmp.path().join("profile"), &[
        ("scout", "Scout", None), ("rivet", "Rivet", None), ("echo", "Echo", None),
    ]);
    engine.queue_command(&chat, send("@Scout @Rivet check")).unwrap();
    until(&engine, || {
        engine.lock().live[&chat].iter().filter(|run| !run.asked.is_empty()).count() == 2
    }).await;
    let answer = |expected: &str| {
        let Some(AgentEvent::Question { id, questions, .. }) = engine.lock().pending_question(&chat)
        else { panic!("missing question") };
        assert!(questions[0].prompt.starts_with(expected));
        engine.queue_command(&chat, UserCommand::Answer {
            command_id: Uuid::new_v4(),
            question_id: id,
            answers: vec![UserInputAnswer {
                question_id: questions[0].id.clone(),
                kind: QuestionKind::Confirm,
                value: "yes".into(),
            }],
        }).unwrap();
        questions[0].id.clone()
    };
    let first = answer("Scout");
    until(&engine, || engine.lock().live[&chat].len() == 1).await;
    assert_eq!(harness.observed().len(), 1);
    assert_eq!(engine.chat_status(&chat).as_deref(), Some("awaiting_input"));
    assert_ne!(first, answer("Rivet"));
    until(&engine, || engine.chat_status(&chat).as_deref() == Some("idle")).await;
    assert_eq!(harness.runs(), 3);
    assert_eq!(harness.bot().as_deref(), Some("echo"));
    let prompt = harness.initial_text();
    assert!(prompt.contains("verify A") && prompt.contains("verify B"), "{prompt}");
    for msg in harness.observed() {
        let ControlMsg::Answer { answers } = msg else { panic!("unexpected control") };
        assert_eq!(answers[0].question_id, "perm-1");
    }
}
