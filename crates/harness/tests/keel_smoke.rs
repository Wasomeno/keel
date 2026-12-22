//! A real turn through the native Keel agent. Requires provider sign-in
//! and is ignored by default. Run with:
//! `cargo test -p keel-harness --test keel_smoke -- --ignored --nocapture`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use keel_harness::{
    Harness, KeelHarness, KeelProfile, ModelId, RunControls, SessionReport, SessionSpec,
};
use keel_proto::{AgentEvent, HarnessId, PermissionMode, TurnStatus};

#[tokio::test]
#[ignore = "live native turn; requires a configured model provider"]
async fn keel_harness_answers_a_real_read_only_prompt() {
    let keel = KeelHarness::keel();
    assert_eq!(keel.id(), HarnessId::Keel);
    assert!(keel.installed());
    let root = std::env::temp_dir().join(format!("keel-smoke-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (data, work) = (root.join("data"), root.join("work"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let report: SessionReport = {
        let seen = Arc::clone(&seen);
        Arc::new(move |id, file| seen.lock().unwrap().push((id, file)))
    };
    let spec = SessionSpec {
        cwd: work.clone(),
        model: ModelId(String::new()), // Keel’s default model.
        reasoning: None,
        resume: None,
        initial_text: "Reply with the word ok and nothing else. Do not use any tools.".into(),
        chat_context: None,
        sidechat_context: None,
        available_bots: None,
        team_bots: Vec::new(),
        team_dispatch: None,
        attachments: Vec::new(),
        report_session: Some(report),
        report_acp_session: None,
        report_acp_card: None,
        data_dir: Some(data.clone()),
        browser_sock: Some(data.join("browser.sock")),
        browser_chat: Some("smoke".into()),
        permission: PermissionMode::Ask,
        plan_mode: false,
        project: None,
        report_usage: None,
        chat_id: None,
        longer_cache: false,
        keep_cache_warm: true,
        idle_eviction_timeout_secs: None,
        scratch: false,
        allow_external_paths: false,
        bot: None,
        direct_teammate: false,
        bot_creator: false,
    };
    let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut stream = keel
        .run(spec, RunControls { inbound: rx })
        .await
        .expect("run");
    let (mut text, mut status, mut tools) = (String::new(), None, 0);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    while let Ok(Some(item)) = tokio::time::timeout_at(deadline, stream.next()).await {
        match item.expect("event") {
            AgentEvent::Text { delta, .. } => text.push_str(&delta),
            AgentEvent::ToolStarted { .. } => tools += 1,
            AgentEvent::Done { status: done } => {
                status = Some(done);
                break;
            }
            _ => {}
        }
    }
    eprintln!("keel smoke reply: {text:?}; status: {status:?}; tools: {tools}");
    assert!(
        matches!(status, Some(TurnStatus::Completed { .. })),
        "{status:?}"
    );
    assert!(text.to_lowercase().contains("ok"), "{text:?}");
    assert_eq!(tools, 0);
    // Keel's session file lives in its own sessions folder.
    let sessions = KeelProfile::sessions_dir(&data);
    let seen = seen.lock().unwrap().clone();
    eprintln!("reported sessions: {seen:?}");
    assert!(
        seen.iter().any(|(_, file)| file
            .as_deref()
            .is_some_and(|f| f.starts_with(&*sessions.to_string_lossy()))),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .filter_map(|(_, file)| file.as_deref())
            .any(|f| std::path::Path::new(f).is_file()),
        "expected persisted session .jsonl file in {sessions:?}: {seen:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
