//! Exercise the real native Ask mode with a disposable two-file workspace.
use super::*;

const DRAFT: &str = "draft.txt";
const RELEASE: &str = "release.txt";
const DRAFT_BODY: &str = "fixture draft";
const RELEASE_ORIGINAL: &str = "original fixture release";
const RELEASE_REPLACEMENT: &str = "proposed fixture release";

#[tokio::test]
async fn allow_once_scopes_to_the_reviewed_write() {
    verify_scope("direct").await;
}

#[tokio::test]
async fn allow_once_scopes_to_the_reviewed_script_child() {
    verify_scope("code").await;
}

async fn verify_scope(mode: &'static str) {
    let scratch = Scratch::new();
    let work = scratch.0.join("work");
    let (port, captured) = start_mock_openai_sse_server(move |number| match (mode, number) {
        ("code", 1) => {
            let draft = json!({"path":DRAFT, "content":DRAFT_BODY, "label":"Writing draft"});
            let release = json!({
                "path":RELEASE, "content":RELEASE_REPLACEMENT, "label":"Proposing release update"
            });
            // Both writes are children of a single script. Its first child
            // approval cannot grant blanket permission for the whole script.
            tool_sse(
                "fixture-script",
                "script",
                json!({
                    "code": format!(
                        "const draft = tool('write', {draft}); \
                         const release = tool('write', {release}); \
                         return draft.text + '\\n' + release.text;"
                    ),
                    "label":"Prepare fixture files"
                }),
            )
        }
        ("direct", 1) => write_tool_sse("fixture-draft", DRAFT, DRAFT_BODY),
        ("direct", 2) => write_tool_sse("fixture-release", RELEASE, RELEASE_REPLACEMENT),
        ("direct", 3) | ("code", 2) => text_sse("Permission fixture finished."),
        _ => panic!("unexpected model request {number} in {mode} mode"),
    })
    .await;
    let (running, mut rpc, _) = start_headless(&scratch.0, port, mode).await;
    fs::write(work.join(RELEASE), RELEASE_ORIGINAL).expect("seed release");

    let chat = call(
        &mut rpc,
        &running,
        "create",
        "create_chat",
        json!({
            "harness":"keel",
            "model":"openai/gpt-4.1",
            "cwd":work,
            "title":"Fixture permission scope"
        }),
    )
    .await;
    let chat_id = chat["chat_id"].as_str().expect("chat id");
    call(
        &mut rpc,
        &running,
        "ask",
        "set_chat_options",
        json!({"chat_id":chat_id, "model":"openai/gpt-4.1", "permission":"ask"}),
    )
    .await;
    call(
        &mut rpc,
        &running,
        "subscribe",
        "subscribe_chat",
        json!({"chat_id":chat_id}),
    )
    .await;
    let mut cursor = rpc.frames.lock().expect("frames").len();
    let start = call(
        &mut rpc,
        &running,
        "send",
        "queue_command",
        json!({
            "chat_id":chat_id,
            "command":{
                "type":"send",
                "command_id":"66666666-6666-4666-8666-666666666666",
                "message_id":"scope-fixture",
                "text":"Write a fixture draft and propose a separate fixture release update. Ask before each write."
            }
        }),
    )
    .await;
    assert_eq!(start["status"], "processed", "{start}");
    let first = wait_agent_event(&rpc, &running, &mut cursor, |e| e["type"] == "question").await;
    assert_write_question(&first, DRAFT);
    assert!(!work.join(DRAFT).exists(), "draft changed before approval");
    assert_eq!(
        fs::read_to_string(work.join(RELEASE)).unwrap(),
        RELEASE_ORIGINAL
    );
    answer(&mut rpc, &running, chat_id, &first, "allow_once").await;

    let second = wait_agent_event(&rpc, &running, &mut cursor, |e| e["type"] == "question").await;
    assert_write_question(&second, RELEASE);
    assert_ne!(first["questions"][0]["id"], second["questions"][0]["id"]);
    assert_files(&work);
    answer(&mut rpc, &running, chat_id, &second, "reject_once").await;

    let finished = wait_agent_event(&rpc, &running, &mut cursor, |e| e["type"] == "done").await;
    assert_eq!(finished["status"]["type"], "completed", "{finished}");
    assert_files(&work);
    shutdown_headless(running).await;
    assert_files(&work);

    let requests = captured.lock().expect("provider requests");
    assert_eq!(
        requests.len(),
        if mode == "code" { 2 } else { 3 },
        "denied write must not trigger extra work"
    );
    assert!(
        requests
            .iter()
            .all(|(line, _)| line.starts_with("POST /v1/chat/completions "))
    );
    let (approved, denied) = if mode == "code" {
        let script = result(&requests[1].1, "fixture-script");
        (script.clone(), script)
    } else {
        (
            result(&requests[1].1, "fixture-draft"),
            result(&requests[2].1, "fixture-release"),
        )
    };
    assert!(
        approved.contains("wrote") && approved.contains(DRAFT),
        "{approved}"
    );
    assert!(
        denied.contains("permission denied: not approved"),
        "{denied}"
    );
}

fn assert_files(work: &Path) {
    assert_eq!(fs::read_to_string(work.join(DRAFT)).unwrap(), DRAFT_BODY);
    assert_eq!(
        fs::read_to_string(work.join(RELEASE)).unwrap(),
        RELEASE_ORIGINAL
    );
}

fn result(request: &str, call_id: &str) -> String {
    let body: Value = serde_json::from_str(request).expect("provider request as JSON");
    let matched: Vec<_> = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|row| row["role"] == "tool" && row["tool_call_id"] == call_id)
        .collect();
    assert_eq!(
        matched.len(),
        1,
        "expected one result for {call_id}: {body}"
    );
    matched[0]["content"]
        .as_str()
        .expect("tool result")
        .to_owned()
}

async fn answer(rpc: &mut Rpc, running: &Running, chat_id: &str, event: &Value, role: &str) {
    let question = &event["questions"][0];
    assert_eq!(question["kind"], "confirm");
    let options = question["options"].as_array().expect("options");
    assert_eq!(options.len(), 2);
    let option = options
        .iter()
        .find(|option| option["role"] == role)
        .expect("matching one-time answer");
    let command_id = if role == "allow_once" {
        "77777777-7777-4777-8777-777777777777"
    } else {
        "88888888-8888-4888-8888-888888888888"
    };
    let result = call(
        rpc, running, role, "queue_command",
        json!({
            "chat_id":chat_id,
            "command":{
                "type":"answer",
                "command_id":command_id,
                "question_id":event["id"],
                "answers":[{"question_id":question["id"], "kind":question["kind"], "value":option["id"]}]
            }
        }),
    ).await;
    assert_eq!(result["status"], "processed", "{result}");
}

async fn call(rpc: &mut Rpc, running: &Running, id: &str, method: &str, params: Value) -> Value {
    let reply = rpc
        .request(
            id,
            json!({"id":id, "method":method, "params":params}).to_string(),
            &running.logs(),
        )
        .await;
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}
