use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures::StreamExt;
use keel_proto::{OptionRole, QuestionKind, UserInputAnswer};

use super::*;
use crate::{ControlMsg, NativeSessionId};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("keel-acp-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        // Python is only the offline fixture's JSON-RPC peer, never executable
        // selection or a client-side terminal in the real integration.
        let exe = path.join("fake-agent");
        fs::write(&exe, FAKE).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
    fn harness(&self) -> AcpHarness {
        AcpHarness::new(AcpProvider::Claude, Some(self.0.join("fake-agent")))
    }
    fn audit(&self) -> String {
        fs::read_to_string(self.0.join("calls")).unwrap_or_default()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn spec(f: &Fixture, text: &str, resume: Option<&str>, report: AcpSessionReport) -> SessionSpec {
    SessionSpec {
        cwd: f.0.clone(),
        model: ModelId(ACP_AGENT_DEFAULT.into()),
        reasoning: None,
        resume: resume.map(|id| NativeSessionId(id.into())),
        initial_text: text.into(),
        chat_context: None,
        sidechat_context: None,
        available_bots: None,
        team_bots: vec![],
        team_dispatch: None,
        attachments: vec![],
        report_session: None,
        report_acp_session: Some(report),
        report_acp_card: None,
        report_usage: None,
        data_dir: None,
        browser_sock: Some("/should-not-be-forwarded".into()),
        browser_chat: None,
        chat_id: Some("synthetic-chat".into()),
        permission: PermissionMode::Ask,
        plan_mode: false,
        project: None,
        longer_cache: false,
        keep_cache_warm: false,
        idle_eviction_timeout_secs: None,
        scratch: true,
        allow_external_paths: false,
        bot: None,
        direct_teammate: false,
        bot_creator: false,
    }
}

fn report() -> AcpSessionReport {
    Arc::new(|binding| {
        assert_eq!(binding.session_id, "test-session");
        assert_eq!(binding.protocol_version, 1);
        assert_eq!(binding.agent_name.as_deref(), Some("fake-v1"));
        Ok(())
    })
}

async fn next(stream: &mut EventStream) -> AgentEvent {
    tokio::time::timeout(Duration::from_secs(8), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

async fn finish(stream: &mut EventStream) -> TurnStatus {
    loop {
        if let AgentEvent::Done { status } = next(stream).await {
            assert!(stream.next().await.is_none(), "single terminal");
            return status;
        }
    }
}

async fn run(
    h: &AcpHarness,
    spec: SessionSpec,
) -> (mpsc::UnboundedSender<ControlMsg>, EventStream) {
    let (sender, inbound) = mpsc::unbounded_channel();
    let stream = h.run(spec, RunControls { inbound }).await.unwrap();
    (sender, stream)
}

#[tokio::test]
async fn probe_and_live_fake_stdio_turn_use_correct_provenance_and_warm_session() {
    let f = Fixture::new();
    let h = f.harness();
    let info = h.probe_initialize(&f.0).await.unwrap();
    assert_eq!(info.agent_name.as_deref(), Some("fake-v1"));
    assert!(info.session_id.is_empty());
    assert_eq!(f.audit(), "initialize\n");

    let called = Arc::new(AtomicUsize::new(0));
    let receipt: AcpSessionReport = {
        let called = called.clone();
        let path = f.0.clone();
        Arc::new(move |binding| {
            report()(binding)?;
            let old = called.fetch_add(1, Ordering::SeqCst);
            let calls = fs::read_to_string(path.join("calls")).unwrap();
            assert_eq!(
                calls
                    .lines()
                    .filter(|line| *line == "session/prompt")
                    .count(),
                old
            );
            Ok(())
        })
    };
    let (_tx, mut first) = run(&h, spec(&f, "ordinary", None, receipt.clone())).await;
    assert!(
        matches!(next(&mut first).await, AgentEvent::ToolStarted { name, .. }
        if name == "Claude Code: keel-ui__show_plan")
    );
    assert!(
        matches!(next(&mut first).await, AgentEvent::ToolFinished { diff: None, output_tail, .. }
        if output_tail.is_empty())
    );
    assert!(
        matches!(next(&mut first).await, AgentEvent::Text { delta, .. } if delta == "exact fake answer")
    );
    assert_eq!(finish(&mut first).await, TurnStatus::Completed {});
    let (_tx, mut second) = run(&h, spec(&f, "ordinary", Some("test-session"), receipt)).await;
    assert_eq!(finish(&mut second).await, TurnStatus::Completed {});
    assert_eq!(called.load(Ordering::SeqCst), 2);
    let calls = f.audit();
    assert_eq!(
        calls.lines().filter(|line| *line == "initialize").count(),
        2
    );
    assert_eq!(
        calls.lines().filter(|line| *line == "session/new").count(),
        1
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| *line == "session/prompt")
            .count(),
        2
    );
    assert_eq!(
        calls.lines().filter(|line| *line == "write denied").count(),
        2
    );
    assert!(!f.0.join("forbidden.txt").exists());
    h.evict_chat("synthetic-chat");
}

#[tokio::test]
async fn a_durable_binding_failure_never_submits_the_prompt() {
    let f = Fixture::new();
    let h = f.harness();
    let denied: AcpSessionReport = Arc::new(|_| Err(fail("test store rejected binding")));
    let (_tx, mut stream) = run(&h, spec(&f, "ordinary", None, denied)).await;
    assert!(
        matches!(finish(&mut stream).await, TurnStatus::Errored { message }
        if message.contains("store rejected binding"))
    );
    assert_eq!(f.audit(), "initialize\nsession/new\n");
}

#[tokio::test]
async fn permission_options_are_exact_once_only_and_scoped_to_question() {
    let f = Fixture::new();
    let h = f.harness();
    let (tx, mut stream) = run(&h, spec(&f, "ask", None, report())).await;
    let AgentEvent::Question { questions, .. } = next(&mut stream).await else {
        panic!("expected question")
    };
    let q = &questions[0];
    assert_eq!(
        q.options.iter().map(|o| o.role).collect::<Vec<_>>(),
        vec![OptionRole::AllowOnce, OptionRole::RejectOnce]
    );
    let answer = |id: &str, value: &str| ControlMsg::Answer {
        answers: vec![UserInputAnswer {
            question_id: id.into(),
            kind: QuestionKind::Select,
            value: value.into(),
        }],
    };
    tx.send(answer("another-run", "allow")).unwrap();
    tx.send(answer(&q.id, "always")).unwrap();
    tx.send(answer(&q.id, "allow")).unwrap();
    assert_eq!(finish(&mut stream).await, TurnStatus::Completed {});
    assert!(f.audit().contains("\nallow\n"));
    assert!(!f.audit().contains("\nalways\n"));
}

#[tokio::test]
async fn stop_cancels_pending_permission_and_waits_for_typed_cancellation() {
    let f = Fixture::new();
    let h = f.harness();
    let (tx, mut stream) = run(&h, spec(&f, "ask", None, report())).await;
    assert!(matches!(
        next(&mut stream).await,
        AgentEvent::Question { .. }
    ));
    tx.send(ControlMsg::Interrupt).unwrap();
    assert_eq!(finish(&mut stream).await, TurnStatus::Interrupted {});
    assert!(
        f.audit()
            .ends_with("cancelled permission\nsession/cancel\n")
    );
}

#[tokio::test]
async fn negotiated_load_drops_replay_and_refuses_different_session_updates() {
    let f = Fixture::new();
    let h = f.harness();
    let (_tx, mut stream) = run(&h, spec(&f, "foreign", Some("test-session"), report())).await;
    let first = next(&mut stream).await;
    assert!(
        matches!(first, AgentEvent::Done { status: TurnStatus::Errored{ message } }
        if message.contains("different external conversation"))
    );
    assert!(stream.next().await.is_none());
    assert!(f.audit().contains("session/load"));
}

#[tokio::test]
async fn eof_missing_terminal_wrong_response_and_incomplete_are_never_success() {
    let f = Fixture::new();
    for (case, expected) in [
        ("eof", "disconnected"),
        ("wrong", "mismatched"),
        ("limit", "reached a limit"),
        ("unfinished", "unfinished tool"),
        ("oversized", "size limit"),
    ] {
        let h = f.harness();
        let (_tx, mut stream) = run(&h, spec(&f, case, None, report())).await;
        assert!(
            matches!(finish(&mut stream).await, TurnStatus::Errored{ message }
            if message.contains(expected)),
            "{case}: expected {expected}"
        );
    }
}

#[tokio::test]
async fn no_second_process_or_prompts_without_scope_or_known_options() {
    let f = Fixture::new();
    let h = f.harness();
    let (tx, mut active) = run(&h, spec(&f, "ask", None, report())).await;
    assert!(matches!(
        next(&mut active).await,
        AgentEvent::Question { .. }
    ));
    let (_other, inbound) = mpsc::unbounded_channel();
    assert!(
        h.run(
            spec(&f, "ordinary", Some("test-session"), report()),
            RunControls { inbound }
        )
        .await
        .is_err()
    );
    tx.send(ControlMsg::Interrupt).unwrap();
    assert_eq!(finish(&mut active).await, TurnStatus::Interrupted {});
    let (_other, inbound) = mpsc::unbounded_channel();
    let mut plan = spec(&f, "ordinary", None, report());
    plan.plan_mode = true;
    assert!(h.run(plan, RunControls { inbound }).await.is_err());

    let mut unknown = spec(&f, "ordinary", None, report());
    unknown.model = ModelId("unknown".into());
    let (_tx, mut stream) = run(&h, unknown).await;
    assert!(
        matches!(finish(&mut stream).await, TurnStatus::Errored { message }
        if message.contains("not advertised"))
    );
    assert_eq!(
        f.audit().lines().filter(|x| *x == "session/prompt").count(),
        1
    );
}

#[tokio::test]
async fn uncooperative_process_is_stopped_without_claiming_ack_or_rollback() {
    let f = Fixture::new();
    let h = f.harness();
    let (tx, mut stream) = run(&h, spec(&f, "hang", None, report())).await;
    assert!(matches!(next(&mut stream).await, AgentEvent::Text { .. }));
    tx.send(ControlMsg::Interrupt).unwrap();
    assert!(
        matches!(finish(&mut stream).await, TurnStatus::Errored { message }
        if message.contains("without a confirmed cancellation"))
    );
    let pid = fs::read_to_string(f.0.join("pid"))
        .unwrap()
        .parse::<i32>()
        .unwrap();
    for _ in 0..30 {
        // SAFETY: signal 0 only checks the specific disposable test child PID.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("uncooperative test child still alive");
}

#[tokio::test]
async fn explicit_catalog_prefers_session_options_and_never_prompts() {
    let f = Fixture::new();
    fs::write(f.0.join("probe-mode"), "options").unwrap();
    let cwd = f.0.join("empty");
    fs::create_dir(&cwd).unwrap();
    let h = f.harness();

    let first = h.acp_model_options(&cwd, None).await.unwrap();
    assert_eq!(
        first
            .models
            .iter()
            .map(|o| o.id.as_str())
            .collect::<Vec<_>>(),
        ["base", "vendor:linked/synthetic",]
    );
    assert_eq!(first.current_model.as_deref(), Some("base"));
    assert_eq!(first.current_reasoning.as_deref(), Some("medium"));
    assert_eq!(
        first
            .reasoning
            .iter()
            .map(|o| o.id.as_str())
            .collect::<Vec<_>>(),
        ["medium"]
    );
    assert_eq!(f.audit(), "initialize\nsession/options\n");

    let linked = ModelId("vendor:linked/synthetic".into());
    let selected = h.acp_model_options(&cwd, Some(&linked)).await.unwrap();
    assert_eq!(selected.current_model.as_deref(), Some(linked.0.as_str()));
    assert!(selected.reasoning.iter().any(|o| o.id == "max"));
    assert_eq!(selected.current_reasoning.as_deref(), Some("max"));
    assert!(f.audit().ends_with(
        "initialize\nsession/options\nsession/new\ninitial model selected\nsession/close\n"
    ));
    assert!(!f.audit().contains("session/prompt"));
    assert_eq!(fs::read_dir(cwd).unwrap().count(), 0);
}

#[tokio::test]
async fn warm_catalog_reuses_one_process_and_never_inherits_effort() {
    let f = Fixture::new();
    fs::write(f.0.join("probe-mode"), "options").unwrap();
    let cwd = f.0.join("empty");
    fs::create_dir(&cwd).unwrap();
    let values = f
        .harness()
        .acp_warm_model_options(&cwd, &[], &|_, _| {}, &|| None)
        .await
        .unwrap();
    let keyed = |index: usize| values[index].0.as_deref();
    let efforts = |index: usize| {
        values[index]
            .1
            .reasoning
            .iter()
            .map(|choice| choice.id.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(values.len(), 3);
    assert_eq!(
        [keyed(0), keyed(1), keyed(2)],
        [None, Some("base"), Some("vendor:linked/synthetic")]
    );
    assert_eq!(efforts(0), ["medium"]);
    assert_eq!(efforts(1), ["medium"]);
    assert_eq!(efforts(2), ["medium", "max"]);
    assert_eq!(values[2].1.current_model.as_deref(), keyed(2));
    assert_eq!(
        f.audit(),
        "initialize\nsession/options\nsession/new\nsession/set_config_option\nsession/close\n"
    );
    assert_eq!(fs::read_dir(cwd).unwrap().count(), 0);
}

#[tokio::test]
async fn warm_catalog_caps_walk_and_prioritizes_exact_preferred_ids() {
    let f = Fixture::new();
    fs::write(f.0.join("probe-mode"), "wide").unwrap();
    let cwd = f.0.join("empty");
    fs::create_dir(&cwd).unwrap();
    let preferred = ["not-offered", "sample-143", "sample-143"].map(|s| ModelId(s.into()));
    let priority = Mutex::new(Some(ModelId("sample-140".into())));
    let values = f
        .harness()
        .acp_warm_model_options(&cwd, &preferred, &|_, _| {}, &|| {
            priority.lock().unwrap().take()
        })
        .await
        .unwrap();
    // Full model catalog is retained even when not all models fit the exact
    // dependent discovery budget. A recent exact ID goes before vendor order.
    assert_eq!(values[0].0, None);
    assert_eq!(values[0].1.models.len(), 145);
    assert_eq!(values[1].0.as_deref(), Some("base"));
    assert_eq!(values[2].0.as_deref(), Some("sample-140"));
    assert_eq!(values[3].0.as_deref(), Some("sample-143"));
    assert_eq!(values[4].0.as_deref(), Some("sample-0"));
    assert!(values.len() <= CATALOG_MODEL_LIMIT + 1);
    assert!(
        !values
            .iter()
            .any(|(model, _)| model.as_deref() == Some("sample-142"))
    );
    assert!(f.audit().ends_with("session/close\n"));
    assert_eq!(f.audit().lines().filter(|m| *m == "initialize").count(), 1);
    assert!(!f.audit().contains("session/prompt"));
}

#[tokio::test]
async fn warm_catalog_bad_confirmation_keeps_base_without_fabricated_row() {
    let f = Fixture::new();
    fs::write(f.0.join("probe-mode"), "warm_unverified").unwrap();
    let cwd = f.0.join("empty");
    fs::create_dir(&cwd).unwrap();
    let values = f
        .harness()
        .acp_warm_model_options(&cwd, &[], &|_, _| {}, &|| None)
        .await
        .unwrap();
    assert_eq!(values.len(), 2);
    assert_eq!(values[0].0, None);
    assert_eq!(values[0].1.models.len(), 2);
    assert_eq!(values[1].0.as_deref(), Some("base"));
    assert_eq!(
        f.audit(),
        "initialize\nsession/new\nsession/set_config_option\n"
    );
}

#[tokio::test]
async fn cancel_warm_catalog_reaps_owned_process_and_releases_foreground() {
    let f = Fixture::new();
    fs::write(f.0.join("probe-mode"), "warm_stall").unwrap();
    let cwd = f.0.join("empty");
    fs::create_dir(&cwd).unwrap();
    let h = Arc::new(f.harness());
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let warm = tokio::spawn({
        let h = h.clone();
        let cwd = cwd.clone();
        let emitted = emitted.clone();
        async move {
            h.acp_warm_model_options(
                &cwd,
                &[],
                &|key, _| emitted.lock().unwrap().push(key),
                &|| None,
            )
            .await
        }
    });
    let pid: i32 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(pid) = fs::read_to_string(f.0.join("warm-pid"))
                .ok()
                .and_then(|pid| pid.parse().ok())
            {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture entered pending request");
    // The next model is still stalled; the base/default are already visible.
    assert_eq!(*emitted.lock().unwrap(), [None, Some("base".into())]);
    warm.abort();
    assert!(warm.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(2), async {
        // SAFETY: signal 0 just checks the disposable fixture child PID.
        while unsafe { libc::kill(pid, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelled warm process was reaped");
    fs::write(f.0.join("probe-mode"), "options").unwrap();
    let foreground = h.acp_model_options(&cwd, None).await.unwrap();
    assert_eq!(foreground.current_model.as_deref(), Some("base"));
    assert!(!f.audit().contains("session/prompt"));
}

#[tokio::test]
async fn fallback_catalog_reports_combined_model_without_fabricated_reasoning() {
    let f = Fixture::new();
    fs::write(f.0.join("probe-mode"), "combined").unwrap();
    let cwd = f.0.join("empty");
    fs::create_dir(&cwd).unwrap();
    let h = f.harness();
    let value = ModelId("sample-carbon-low".into());
    let result = h.acp_model_options(&cwd, Some(&value)).await.unwrap();
    assert_eq!(result.current_model.as_deref(), Some(value.0.as_str()));
    assert!(
        result
            .models
            .iter()
            .any(|v| v.name == "Sample Carbon / Low")
    );
    assert_eq!(result.current_reasoning, None);
    assert!(result.reasoning.is_empty());
    assert_eq!(
        f.audit(),
        "initialize\nsession/new\nsession/set_config_option\nsession/close\n"
    );
}

#[tokio::test]
async fn discovery_refuses_user_workspace_and_reports_absent_selector() {
    let f = Fixture::new();
    fs::write(f.0.join("probe-mode"), "empty_options").unwrap();
    let h = f.harness();
    assert!(h.acp_model_options(&f.0, None).await.is_err());
    assert!(f.audit().is_empty());
    let cwd = f.0.join("empty");
    fs::create_dir(&cwd).unwrap();
    assert_eq!(
        h.acp_model_options(&cwd, None).await.unwrap(),
        AcpModelOptions::default()
    );
    assert_eq!(f.audit(), "initialize\nsession/options\n");
}

#[tokio::test]
async fn run_rechecks_entire_selection_and_never_prompts_if_effort_switches_model() {
    let f = Fixture::new();
    let h = f.harness();
    fs::write(f.0.join("probe-mode"), "standard").unwrap();
    let mut selected = spec(&f, "configured", None, report());
    selected.model = ModelId("vendor:linked/synthetic".into());
    selected.reasoning = Some(ReasoningLevel("max".into()));
    let (_tx, mut stream) = run(&h, selected).await;
    assert_eq!(finish(&mut stream).await, TurnStatus::Completed {});
    assert!(
        f.audit()
            .ends_with("session/set_config_option\nsession/set_config_option\nsession/prompt\n")
    );

    h.evict_chat("synthetic-chat");
    fs::write(f.0.join("probe-mode"), "effort_drifts_model").unwrap();
    let mut drift = spec(&f, "configured", None, report());
    drift.model = ModelId("vendor:linked/synthetic".into());
    drift.reasoning = Some(ReasoningLevel("max".into()));
    let (_tx, mut stream) = run(&h, drift).await;
    assert!(
        matches!(finish(&mut stream).await, TurnStatus::Errored { message } if message.contains("confirm the requested model"))
    );
    assert_eq!(
        f.audit().lines().filter(|m| *m == "session/prompt").count(),
        1
    );
}

#[tokio::test]
async fn reported_runtime_fallback_is_not_success_and_is_not_retried() {
    let f = Fixture::new();
    fs::write(f.0.join("probe-mode"), "standard").unwrap();
    let h = f.harness();
    let mut selected = spec(&f, "runtime_drift", None, report());
    selected.model = ModelId("vendor:linked/synthetic".into());
    selected.reasoning = Some(ReasoningLevel("max".into()));
    let (_tx, mut stream) = run(&h, selected).await;
    assert!(
        matches!(finish(&mut stream).await, TurnStatus::Errored { message } if message.contains("changed an explicit model"))
    );
    assert_eq!(
        f.audit().lines().filter(|m| *m == "session/prompt").count(),
        1
    );
}

#[test]
fn reports_current_only_when_advertised_and_refuses_conflicting_nested_values() {
    let opts = json!([{"id": "a", "type": "select", "category": "model",
        "currentValue": "unoffered",
        "options": [{"group":"sample","name":"Sample","options":[{"value":"one","name":"One"}]}]}]);
    let result = options::report(&opts).unwrap();
    assert_eq!(result.current_model, None);
    let mut dup = opts.clone();
    dup[0]["options"]
        .as_array_mut()
        .unwrap()
        .push(json!({"group":"another","name":"Another",
        "options":[{"value":"one","name":"Another One"}]}));
    assert!(options::report(&dup).is_err());
}

#[test]
fn documented_context_is_bound_to_an_exact_advertised_vendor_model() {
    let pick = |id: &str| AcpOption {
        id: id.into(),
        // Identical marketing labels deliberately do not grant a badge.
        name: "Gemini 4 Neon".into(),
        ..AcpOption::default()
    };
    let mut catalog = AcpModelOptions {
        models: [
            "gemini-4-neon",
            "gemini-4-neon-xhigh",
            "gemini-4-neon-unverified",
            "orchestrator-neon",
            "gemini-4-carbon",
            "gemini-4-hydrogen",
            "gemini-4-argon",
        ]
        .map(pick)
        .to_vec(),
        reasoning: vec![pick("gemini-4-neon")],
        ..AcpModelOptions::default()
    };
    let mut droid = catalog.clone();
    droid.include_documented_context(AcpProvider::Factory);
    assert_eq!(droid, catalog);
    catalog.include_documented_context(AcpProvider::Antigravity);
    assert!(catalog.models.iter().all(|o| o.context_window.is_none()));
    assert_eq!(
        catalog
            .models
            .iter()
            .map(|o| o.context_window_upper_bound.as_deref())
            .collect::<Vec<_>>(),
        [Some("512K"), Some("512K"), None, None, None, None, None]
    );
    assert!(catalog.reasoning[0].context_window_upper_bound.is_none());
}

#[test]
fn old_acp_catalog_rows_omit_unknown_window_fields() {
    let old = json!({"id":"plain","name":"Plain"});
    let decoded: AcpOption = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(decoded.context_window, None);
    assert_eq!(decoded.context_window_upper_bound, None);
    assert_eq!(serde_json::to_value(decoded).unwrap(), old);
}

const FAKE: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, sys
base = pathlib.Path.cwd()
log_dir = pathlib.Path(__file__).resolve().parent
mode_path = log_dir / "probe-mode"
mode = mode_path.read_text() if mode_path.exists() else ""
model = "sample-neon-high" if mode=="combined" else "base"
effort = "medium"
sid = 'test-session'
def config():
    if mode in ("", "empty_options"):
        return []
    if mode=="combined":
        rows=[{"value":"sample-neon-high","name":"Sample Neon / High"},
              {"value":"sample-carbon-low","name":"Sample Carbon / Low"}]
    else:
        rows=[{"value":"base","name":"Base"}, {"value":"vendor:linked/synthetic","name":"Linked model"}]
    if mode=="wide":
        rows = rows[:1] + [{"value":f"sample-{i}","name":f"Sample {i}"} for i in range(144)]
    models={"id":"model_id","type":"select","category":"model","currentValue":model,"options":[
        {"group":"recommended","name":"Recommended","options": rows[:1]},
        {"group":"other","name":"Other","options": rows[1:]},
    ]}
    if mode=="combined":
        return [models]
    levels = [{"value":"medium","name":"Medium"}]
    if model=="vendor:linked/synthetic" or mode=="effort_drifts_model":
        levels.append({"value":"max","name":"Max"})
    return [models,{"id":"effort_id","type":"select","category":"thought_level",
                    "currentValue":effort,"options":levels}]

def emit(o):
    print(json.dumps({'jsonrpc':'2.0',**o}), flush=True)
def audit(line):
    with (log_dir / 'calls').open('a') as f:
        f.write(line + '\n')
def update(update, session=sid):
    emit({'method':'session/update','params':{'sessionId':session,'update':update}})
def msg(text, session=sid):
    update({'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':text}},session)
def result(id, response):
    emit({'id':id,'result':response})
def read():
    return json.loads(sys.stdin.readline())
def tool(status):
    update({'sessionUpdate':'tool_call','toolCallId':'tool','title':'keel-ui__show_plan','status':status,
            'content':[{'type':'content','content':{'type':'text','text':'untrusted'}}]})
for line in sys.stdin:
    req=json.loads(line); mid=req.get('id'); method=req['method']; p=req['params']
    audit(method)
    if method=='initialize':
        assert p['clientCapabilities']=={}
        assert p['protocolVersion']==1
        caps={'loadSession':True}
        if mode:
            caps['sessionCapabilities']={'close':{}}
        if mode in ('options','empty_options'):
            caps['sessionCapabilities']['options']={}
        result(mid,{'protocolVersion':1,'agentInfo':{'name':'fake-v1','version':'1'},
                    'agentCapabilities':caps})
    elif method=='session/options':
        assert 'mcpServers' not in p and 'sessionId' not in p
        result(mid,{'configOptions':config()})
    elif method=='session/new':
        assert pathlib.Path(p['cwd']).resolve()==base.resolve()
        assert p['mcpServers']==[]
        if 'configOptions' in p:
            assert mode=='options' and p['configOptions']==[
                {'configId':'model_id','value':'vendor:linked/synthetic'}]
            model='vendor:linked/synthetic'
            effort='max'
            audit('initial model selected')
        result(mid,{'sessionId':sid,'configOptions':config()})
    elif method=='session/close':
        assert p['sessionId']==sid
        result(mid,{})
    elif method=='session/set_config_option':
        assert p['sessionId']==sid
        if p['configId']=='model_id':
            if mode=="warm_stall":
                (log_dir / "warm-pid").write_text(str(os.getpid()))
                import time
                time.sleep(30)
            if mode!="warm_unverified":
                model=p['value']
            effort='medium'
        elif p['configId']=='effort_id':
            effort=p['value']
            if mode=='effort_drifts_model':
                model='base'
        else:
            assert False
        result(mid,{'configOptions':config()})
    elif method=='session/load':
        assert p['sessionId']==sid and p['mcpServers']==[]
        msg('historical replay must not reappear')
        result(mid,{})
    elif method=='session/prompt':
        text=p['prompt'][0]['text']
        assert p['sessionId']==sid and len(p['prompt'])==1
        if text in ('configured','runtime_drift'):
            assert model=='vendor:linked/synthetic' and effort=='max'
            if text=='runtime_drift':
                model='base'
                update({'sessionUpdate':'config_option_update','configOptions':config()})
        if text=='eof':
            break
        if text=='wrong':
            result(mid+1,{'stopReason':'end_turn'}); continue
        if text=='limit':
            result(mid,{'stopReason':'max_tokens'}); continue
        if text=='oversized':
            print('x'*(1024*1024),flush=True); continue
        if text=='unfinished':
            tool('pending')
        if text=='foreign':
            msg('must not escape', 'other-chat')
        if text=='hang':
            (base / 'pid').write_text(str(os.getpid()))
            msg('still working')
            assert read()['method']=='session/cancel'
            import time
            time.sleep(30)
        if text=='ask':
            emit({'id':'permission','method':'session/request_permission','params':{
                'sessionId':sid,'toolCall':{'toolCallId':'x','title':'Write a local note',
                                           'rawInput':{'path':'note.txt'}},
                'options':[{'optionId':'always','kind':'allow_always'},
                           {'optionId':'allow','kind':'allow_once'},
                           {'optionId':'deny','kind':'reject_once'}]}})
            answer=read()['result']['outcome']
            if answer['outcome']=='cancelled':
                audit('cancelled permission')
                cancel=read()
                audit(cancel['method'])
                assert cancel['params']['sessionId']==sid and cancel['method']=='session/cancel'
                result(mid,{'stopReason':'cancelled'})
                continue
            audit(answer['optionId'])
        if text=='ordinary':
            emit({'id':91,'method':'fs/write_text_file','params':{
                'sessionId':sid,'path':str(base/'forbidden.txt'),'content':'never'}})
            assert read()['error']['code']==-32601
            audit('write denied')
            tool('completed')
            msg('exact fake answer')
        result(mid,{'stopReason':'end_turn'})
"#;

#[cfg(target_os = "macos")]
#[tokio::test]
async fn chat_mcp_settings_are_per_agent_and_local_endpoints_require_an_active_turn() {
    use keel_proto::{UiSettings, settings::AgentTools};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let f = Fixture::new();
    let mut chat = spec(&f, "hello", None, report());
    let isolated = tools::Selection::read(&chat, AcpProvider::Claude).unwrap();
    assert!(
        tools::Bridge::start(isolated, &chat)
            .unwrap()
            .descriptors
            .is_empty()
    );
    chat.data_dir = Some(f.0.clone());
    let settings = f.0.join("ui-settings.json");
    let mut prefs = UiSettings::default();
    assert!(!AgentTools::default().user_servers);
    prefs.agent_tools.insert(
        "acp_factory".into(),
        AgentTools {
            builtins: false,
            skills: false,
            ..Default::default()
        },
    );
    prefs.agent_tools.insert(
        "acp_claude".into(),
        AgentTools {
            builtins: false,
            ..Default::default()
        },
    );
    prefs.write_to(&settings).unwrap();
    let factory = tools::Selection::read(&chat, AcpProvider::Factory).unwrap();
    assert!(
        tools::Bridge::start(factory, &chat)
            .unwrap()
            .descriptors
            .is_empty()
    );
    let selection = tools::Selection::read(&chat, AcpProvider::Claude).unwrap();
    let bridge = tools::Bridge::start(selection, &chat).unwrap();
    assert_eq!(bridge.descriptors.len(), 1);
    let server = &bridge.descriptors[0];
    assert_eq!(server["name"], "keel-skills");
    assert_eq!(server["env"], json!([]));
    assert!(!server.to_string().contains("should-not-be-forwarded"));
    let path = PathBuf::from(server["args"][1].as_str().unwrap());
    let mut stream = BufReader::new(tokio::net::UnixStream::connect(&path).await.unwrap());
    async fn rpc(
        stream: &mut BufReader<tokio::net::UnixStream>,
        method: &str,
        params: Value,
    ) -> Value {
        let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        stream
            .get_mut()
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(2), stream.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    }
    let list = rpc(&mut stream, "tools/list", json!({})).await;
    assert!(!list.to_string().contains("keel-modeling/references/"));
    let read = json!({"name":"keel_skill","arguments":{"name":"keel-docx"}});
    assert_eq!(
        rpc(&mut stream, "tools/call", read.clone()).await["isError"],
        true
    );
    bridge.begin_turn(None);
    let skill = rpc(&mut stream, "tools/call", read.clone()).await;
    assert!(
        skill["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("keel-docx")
    );
    let bad = json!({"name":"keel_skill","arguments":{"name":"../ui-settings.json"}});
    assert_eq!(rpc(&mut stream, "tools/call", bad).await["isError"], true);
    bridge.end_turn();
    assert_eq!(rpc(&mut stream, "tools/call", read).await["isError"], true);
    drop(bridge);
    assert!(!path.exists());
    fs::write(settings, "invalid").unwrap();
    assert!(tools::Selection::read(&chat, AcpProvider::Claude).is_err());
}
