//! A loopback HTTP MCP server commits, then closes the connection without an
//! acknowledgement. A scripted provider retries with a new call ID and then
//! requests a *different* write. Neither the server nor its file deduplicates.
use std::{
    fs::{self, OpenOptions},
    io::Write,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use keel_core::{Harness, RunEvent, RunStop, Session};
use keel_llm_protocol::openai_chat::OpenAiChat;
use keel_llm_route::{Auth, Client, Framing, Route};
use keel_llm_types::{Compat, ProtocolId};
use keel_mcp::McpConfig;
use keel_tools::{PermissionGate, ToolRegistry, Workspace};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

const NAME: &str = "ledger__append";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn post(stream: &mut TcpStream) -> (String, Value) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let mut words = line.split_whitespace();
    assert_eq!(words.next(), Some("POST"));
    let path = words.next().unwrap().to_owned();
    let mut length = None;
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        if line.trim().is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        assert!(!name.eq_ignore_ascii_case("authorization"));
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let length = length.unwrap();
    assert!(length < 64 * 1024);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    (path, serde_json::from_slice(&body).unwrap())
}

async fn reply(stream: &mut TcpStream, mime: &str, body: &str) {
    let status = if body.is_empty() {
        "202 Accepted"
    } else {
        "200 OK"
    };
    let headers = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await.unwrap();
    stream.write_all(body.as_bytes()).await.unwrap();
}

fn call(id: &str, row: &str) -> Value {
    json!({"tool_calls": [{
        "index": 0, "id": id, "type": "function",
        "function": {"name": NAME, "arguments": json!({"row":row}).to_string()}
    }]})
}

// Keep accepting actual MCP writes through the positive control. A retry
// reaching the transport cannot pass merely because the server went away.
async fn serve(listener: TcpListener, ledger: &Path) -> Vec<(String, String)> {
    let mut requests = 0;
    let mut writes = 0;
    let mut results = Vec::new();
    loop {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (path, body) = post(&mut stream).await;
        if path == "/mcp" {
            let result = match body["method"].as_str().unwrap() {
                "initialize" => json!({
                    "protocolVersion": body["params"]["protocolVersion"],
                    "capabilities":{"tools":{}}, "serverInfo":{"name":"ledger","version":"1"}
                }),
                "notifications/initialized" => {
                    reply(&mut stream, "application/json", "").await;
                    continue;
                }
                "tools/list" => json!({"tools":[{
                    "name":"append", "description":"Append one row.",
                    "inputSchema":{"type":"object","properties":{"row":{"type":"string"}},"required":["row"]}
                }]}),
                "tools/call" => {
                    assert_eq!(body["params"]["name"], "append");
                    let row = body["params"]["arguments"]["row"].as_str().unwrap();
                    assert!(matches!(row, "alpha" | "beta"));
                    let mut file = OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(ledger)
                        .unwrap();
                    writeln!(file, "{row}").unwrap();
                    file.sync_all().unwrap();
                    writes += 1;
                    if writes == 1 {
                        // Real EOF, not a JSON-RPC error or an injected ToolOutcome.
                        drop(stream);
                        continue;
                    }
                    json!({"content":[{"type":"text","text":format!("recorded {row}")}]})
                }
                method => panic!("unexpected MCP method: {method}"),
            };
            let response = json!({"jsonrpc":"2.0","id":body["id"],"result":result});
            reply(&mut stream, "application/json", &response.to_string()).await;
            continue;
        }
        assert_eq!(path, "/v1/chat/completions");
        let messages = body["messages"].as_array().unwrap();
        if requests > 0 {
            let last = messages.last().unwrap();
            assert_eq!(last["role"], "tool");
            results.push((
                last["tool_call_id"].as_str().unwrap().to_owned(),
                last["content"].as_str().unwrap().to_owned(),
            ));
        }
        let (delta, finish) = match requests {
            0 => {
                assert_eq!(body["tools"][0]["function"]["name"], NAME);
                assert!(!ledger.exists());
                (call("first", "alpha"), "tool_calls")
            }
            1 => {
                assert_eq!(fs::read_to_string(ledger).unwrap(), "alpha\n");
                (call("retry", "alpha"), "tool_calls")
            }
            2 => (call("different", "beta"), "tool_calls"),
            3 => (json!({"content":"Done."}), "stop"),
            _ => unreachable!(),
        };
        let chunk = json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
        let end = json!({"choices":[{"index":0,"delta":{},"finish_reason":finish}]});
        let sse = format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n");
        reply(&mut stream, "text/event-stream", &sse).await;
        if finish == "stop" {
            return results;
        }
        requests += 1;
    }
}

async fn run(root: &Path, url: &str) {
    let mut config = McpConfig::default();
    config.servers.insert(
        "ledger".into(),
        serde_json::from_value(json!({"url":format!("{url}/mcp")})).unwrap(),
    );
    let mut setup = config.connect(&[], Some(root)).await;
    assert!(setup.warnings.is_empty(), "{:?}", setup.warnings);
    assert_eq!(setup.tools.len(), 1);
    let mut tools = ToolRegistry::new();
    tools.register(setup.tools.pop().unwrap());
    let route = Route {
        provider: "loopback".into(),
        model: "synthetic".into(),
        endpoint: format!("{url}/v1/chat/completions"),
        protocol: Arc::new(OpenAiChat::new(Compat::for_protocol(
            ProtocolId::OpenAiChat,
        ))),
        auth: Auth::None,
        framing: Framing::Sse,
        headers: Vec::new(),
        context_window: 16_000,
        max_output_tokens: 256,
    };
    let mut harness = Harness::new(
        Session::new(route, Client::new().unwrap()),
        Arc::new(tools),
        Workspace::open(root).unwrap(),
    )
    .with_permissions(PermissionGate::AllowAll)
    .with_max_turns(5);
    let mut results = Vec::new();
    let outcome = harness
        .run("Record alpha and beta once each.", |event| {
            if let RunEvent::ToolFinished {
                call_id,
                is_error,
                effect_unknown,
                summarizes_children,
                ..
            } = event
            {
                assert!(!summarizes_children);
                results.push((call_id.to_owned(), is_error, effect_unknown));
            }
        })
        .await
        .unwrap();
    assert_eq!(outcome.stop, RunStop::EndTurn);
    assert_eq!(outcome.turns, 4);
    assert_eq!(
        results,
        [
            ("first".to_owned(), true, true),
            ("retry".to_owned(), true, true),
            ("different".to_owned(), false, false),
        ]
    );
}

#[tokio::test]
async fn dropped_mcp_ack_blocks_the_same_write_but_allows_a_distinct_one() {
    let root = std::env::temp_dir().join(format!("keel-lost-ack-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let scratch = Scratch(root);
    let ledger = scratch.0.join("rows");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (results, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(serve(listener, &ledger), run(&scratch.0, &url))
    })
    .await
    .expect("bounded MCP loopback test");

    assert_eq!(fs::read_to_string(&ledger).unwrap(), "alpha\nbeta\n");
    let [first, retry, other] = results.as_slice() else {
        panic!("{results:?}")
    };
    assert_eq!(first.0, "first");
    assert!(first.1.starts_with("ERROR: Effect unknown."), "{first:?}");
    assert!(first.1.contains("MCP tool"), "{first:?}");
    assert_eq!(retry.0, "retry");
    assert!(retry.1.starts_with("ERROR: Effect unknown."), "{retry:?}");
    assert!(retry.1.contains("not repeated"), "{retry:?}");
    assert_eq!(other.0, "different");
    assert_eq!(other.1, "recorded beta");
}
