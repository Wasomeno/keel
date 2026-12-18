//! Browser, Design Bank, and Design Frames MCP surfaces on the same local socket.
//!
//! Keel’s native agent spawns this as a built-in tool server. It speaks MCP
//! on stdio and dials
//! `{data_dir}/browser.sock`. Each call carries the per-launch token from
//! `KEEL_BROWSER_TOKEN` and the chat id from `KEEL_BROWSER_CHAT`, both set
//! in this process's env by the harness that spawned it (never argv).

use std::io::{BufRead, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use keel_proto::{BROWSER_TOOLS, DESIGN_BANK_TOOLS as DESIGN, mcp::BROWSER_SNAPSHOT_MODES};
use serde_json::{Value, json};

const SNAP: &str = r#""snapshot":{"type":"string","enum":["diff","full","none"],"description":"Page state in the reply: diff (default; what changed since your last look), full, or none"}"#;
const REF: &str =
    r#""ref":{"type":"string","description":"Element ref from the snapshot, like e12"}"#;
const SEL: &str =
    r#""selector":{"type":"string","description":"CSS selector, when there is no ref"}"#;

fn design_tools() -> Value {
    let platform = json!({"type":"string","enum":["web","ios","android"]});
    json!([
        json!({"name":DESIGN[0],"description":"Search pre-indexed screenshots by keywords and platform. Call design_view on bank or saved IDs for visuals. Product-only results are uncaptured leads. Use scope bank for indexed results only.",
            "inputSchema":{"type":"object","properties":{"query":{"type":"string"},"platform":platform,"scope":{"type":"string","enum":["all","bank","directory","saved"]},"viewport":{"type":"string","enum":["desktop","mobile-web","mobile"]},"limit":{"type":"integer","minimum":1,"maximum":20}}}}),
        json!({"name":DESIGN[1],"description":"Get a bank screenshot and measured web styles or promotional image palette by search ID, or retrieve a saved project image. Works offline.",
            "inputSchema":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}}),
        json!({"name":DESIGN[2],"description":"Sample computed typography, colors, spacing, radii and layout from visible elements in the current Keel browser tab.",
            "inputSchema":{"type":"object","properties":{}}}),
        json!({"name":DESIGN[3],"description":"Only on user request, save a web viewport or attached screenshot to this project's design library. Re-saving the same image replaces its tags and title.",
            "inputSchema":{"type":"object","properties":{"title":{"type":"string"},"tags":{"type":"string","description":"Keywords for industry, screen, components and style"},"platform":platform,"source":{"type":"string","enum":["viewport","attachment"]},"attachment":{"type":"integer","minimum":1,"description":"Image number on the current message, starting at 1. Required for attachment."}},"required":["title","platform","source"]}})
    ])
}

fn browser_tools() -> Value {
    let [
        browser_open_pane,
        browser_navigate,
        browser_snapshot,
        browser_click,
        browser_type,
        browser_select_option,
        browser_press_key,
        browser_scroll,
        browser_wait_for,
        browser_handle_dialog,
        browser_upload,
        browser_console,
        browser_screenshot,
    ] = BROWSER_TOOLS;
    let snapshot_modes = json!(BROWSER_SNAPSHOT_MODES);
    let raw = format!(
        r#"[
  {{"name":"{browser_open_pane}","description":"Show Keel's browser pane to the user. Every other tool works without it.","inputSchema":{{"type":"object","properties":{{}}}}}},
  {{"name":"{browser_navigate}","description":"Open a URL in Keel's built-in browser, the default for local previews and interactive pages. Use web_search or web_fetch for public information.","inputSchema":{{"type":"object","properties":{{"url":{{"type":"string","description":"HTTP(S) URL, localhost address, or data: URL if Browser settings allow it."}},{SNAP}}},"required":["url"]}}}},
  {{"name":"{browser_snapshot}","description":"Read interactive elements with refs, visible text, or a sample of computed design styles from the live tab.","inputSchema":{{"type":"object","properties":{{"mode":{{"type":"string","enum":{snapshot_modes},"description":"interactive (default), text (visible text), or design (computed styles)"}}}}}}}},
  {{"name":"{browser_click}","description":"Click an element by ref (or selector, or x/y viewport pixels). Waits for any navigation it starts, then returns what changed.","inputSchema":{{"type":"object","properties":{{{REF},{SEL},"x":{{"type":"number"}},"y":{{"type":"number"}},"double":{{"type":"boolean"}},{SNAP}}}}}}},
  {{"name":"{browser_type}","description":"Replace the text of a field (by ref or selector; else the focused one). submit presses Enter after.","inputSchema":{{"type":"object","properties":{{"text":{{"type":"string"}},{REF},{SEL},"submit":{{"type":"boolean"}},{SNAP}}},"required":["text"]}}}},
  {{"name":"{browser_select_option}","description":"Choose options in a <select> by label or value.","inputSchema":{{"type":"object","properties":{{{REF},{SEL},"values":{{"type":"array","items":{{"type":"string"}}}},{SNAP}}},"required":["values"]}}}},
  {{"name":"{browser_press_key}","description":"Press a key on an element (by ref or selector) or the focused one: Enter, Escape, Tab, ArrowDown, Meta+a.","inputSchema":{{"type":"object","properties":{{"key":{{"type":"string"}},{REF},{SEL},{SNAP}}},"required":["key"]}}}},
  {{"name":"{browser_scroll}","description":"Scroll the page or an element by dx/dy pixels, to an edge, or bring a ref into view.","inputSchema":{{"type":"object","properties":{{"dx":{{"type":"number"}},"dy":{{"type":"number","description":"Positive scrolls down"}},"to":{{"type":"string","enum":["top","bottom","left","right"]}},{REF},{SEL},{SNAP}}}}}}},
  {{"name":"{browser_wait_for}","description":"Wait until text appears, an element (ref or selector) appears, the URL matches, or the page loads; gone waits for it to disappear instead. Or wait a number of seconds.","inputSchema":{{"type":"object","properties":{{"text":{{"type":"string"}},{REF},{SEL},"url":{{"type":"string","description":"URL or substring; * matches anything"}},"load":{{"type":"boolean"}},"gone":{{"type":"boolean"}},"seconds":{{"type":"number"}},"timeout_ms":{{"type":"number","description":"Default 5000, max 30000"}},{SNAP}}}}}}},
  {{"name":"{browser_handle_dialog}","description":"Answer the page's open confirm or prompt dialog. Unanswered ones are dismissed after 30 s.","inputSchema":{{"type":"object","properties":{{"accept":{{"type":"boolean","description":"Default true"}},"text":{{"type":"string","description":"A prompt's answer"}},{SNAP}}}}}}},
  {{"name":"{browser_upload}","description":"Put files into a file input (by ref). Paths are relative to the project folder; files outside it are refused.","inputSchema":{{"type":"object","properties":{{{REF},{SEL},"paths":{{"type":"array","items":{{"type":"string"}}}},{SNAP}}},"required":["paths"]}}}},
  {{"name":"{browser_console}","description":"The tab's recent console messages and page errors.","inputSchema":{{"type":"object","properties":{{"level":{{"type":"string","enum":["all","error","warning","info"]}},"limit":{{"type":"number","description":"Default 50"}},"clear":{{"type":"boolean"}}}}}}}},
  {{"name":"{browser_screenshot}","description":"Capture the viewport, or the whole page with full_page. The PNG is saved (path in the result) and shown to the user automatically.","inputSchema":{{"type":"object","properties":{{"full_page":{{"type":"boolean"}}}}}}}}
]"#
    );
    serde_json::from_str(&raw).expect("tool list is valid JSON")
}

pub enum Surface {
    Browser,
    DesignBank,
    DesignFrames,
}

impl Surface {
    fn name(&self) -> &'static str {
        match self {
            Self::Browser => keel_proto::BROWSER_MCP_NAME,
            Self::DesignBank => keel_proto::DESIGN_BANK_MCP_NAME,
            Self::DesignFrames => keel_proto::design_frames::MCP_NAME,
        }
    }

    fn tools(&self) -> Value {
        match self {
            Self::Browser => browser_tools(),
            Self::DesignBank => design_tools(),
            Self::DesignFrames => super::mcp_frames::tools(),
        }
    }
}

pub fn run(socket: PathBuf, surface: Surface) -> i32 {
    let tools = surface.tools();
    let advertised = tools.as_array().expect("MCP tool list");

    let link = Link {
        socket,
        token: std::env::var(if matches!(surface, Surface::DesignFrames) {
            "KEEL_DESIGN_FRAMES_TOKEN"
        } else {
            "KEEL_BROWSER_TOKEN"
        })
        .unwrap_or_default(),
        chat: std::env::var("KEEL_BROWSER_CHAT").unwrap_or_default(),
    };
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Notifications have no id.
        if msg.get("id").is_none() {
            continue;
        }
        let id = msg["id"].clone();
        let method = msg["method"].as_str().unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let reply = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": surface.name(), "version": env!("CARGO_PKG_VERSION") }
                }
            }),
            "ping" => json!({"jsonrpc":"2.0","id": id, "result": {}}),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": &tools }
            }),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or("");
                let mut args = params.get("arguments").cloned().unwrap_or(json!({}));
                if let Some(obj) = args.as_object_mut() {
                    obj.remove("label");
                }
                let outcome = if matches!(surface, Surface::DesignFrames)
                    && args.to_string().len() > keel_proto::design_frames::ARG_BYTES
                {
                    Err("Frame command too large. Use fewer layers per operation.".into())
                } else if advertised
                    .iter()
                    .any(|tool| tool["name"].as_str() == Some(name))
                {
                    call_sock(&link, name, args)
                } else {
                    Err(format!(
                        "Tool {name:?} is not offered by {}",
                        surface.name()
                    ))
                };
                match outcome {
                    Ok(result) if matches!(surface, Surface::DesignFrames) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": frame_reply(result)
                    }),
                    Ok(result) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "content": content(result), "isError": false }
                    }),
                    Err(message) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": message }],
                            "isError": true
                        }
                    }),
                }
            }
            other => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {other}") }
            }),
        };
        if writeln!(stdout, "{}", reply).is_err() {
            break;
        }
        let _ = stdout.flush();
    }
    0
}

/// Tool output as MCP content. The page text goes as plain text (a JSON
/// string would escape every newline and quote), then one compact JSON line
/// with the url, title and other fields: chat rows keep only the end of a
/// long result, so that line must come last. A screenshot's PNG becomes an
/// image block, led by where it was saved and that the user already sees it.
fn content(mut result: Value) -> Value {
    let image = result
        .as_object_mut()
        .and_then(|o| o.remove("image_base64"));
    let mime = result
        .as_object_mut()
        .and_then(|o| o.remove("image_mime"))
        .and_then(|m| m.as_str().map(str::to_string))
        .unwrap_or_else(|| "image/png".to_string());
    let saved = result
        .get("saved_path")
        .and_then(Value::as_str)
        .map(str::to_string);
    let page = result
        .as_object_mut()
        .and_then(|o| o.remove("text"))
        .and_then(|t| t.as_str().map(str::to_string))
        .unwrap_or_default();
    let footer = serde_json::to_string(&result).unwrap_or_default();
    let body = if page.trim().is_empty() {
        footer
    } else {
        format!("{}\n\n{footer}", page.trim_end())
    };
    let mut out = Vec::new();
    if let Some(path) = saved {
        out.push(json!({
            "type": "text",
            "text": format!("Saved to {path} — the screenshot is shown to the user in the chat automatically (no need to attach or send it).")
        }));
    }
    if let Some(data) = image
        .as_ref()
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.push(json!({ "type": "image", "data": data, "mimeType": mime }));
    }
    out.push(json!({ "type": "text", "text": body }));
    Value::Array(out)
}

fn frame_reply(mut result: Value) -> Value {
    // Keep the high-entropy payload once. Code Mode forwards an actual MCP
    // image attachment to the model; structuredContent is only the metadata.
    let image_fields = result.as_object_mut().and_then(|object| {
        let data = object.remove("image_base64")?;
        let mime = object.remove("image_mime")?;
        Some((data, mime))
    });
    let mut payload = result.clone();
    if let Some((data, mime)) = image_fields {
        payload["image_base64"] = data;
        payload["image_mime"] = mime;
    }
    json!({"content":content(payload), "structuredContent":result, "isError":false})
}

struct Link {
    socket: PathBuf,
    token: String,
    chat: String,
}

/// Longer than the host's own 60 s limit, so its timeout message wins.
const READ_TIMEOUT: Duration = Duration::from_secs(65);

const METHODS: &[&str] = &[
    "open_pane",
    "navigate",
    "snapshot",
    "click",
    "type",
    "select_option",
    "press_key",
    "scroll",
    "wait_for",
    "handle_dialog",
    "upload",
    "console",
    "screenshot",
];

fn call_sock(link: &Link, tool: &str, args: Value) -> Result<Value, String> {
    let Some(method) = tool
        .strip_prefix("browser_")
        .filter(|m| METHODS.contains(m))
        .or_else(|| DESIGN.contains(&tool).then_some(tool))
        .or_else(|| {
            keel_proto::design_frames::TOOLS
                .contains(&tool)
                .then_some(tool)
        })
    else {
        return Err(format!("unknown tool: {tool}"));
    };
    request_socket(link, method, tool, args)
}

pub(crate) fn render_model(socket: PathBuf, chat: &str, params: Value) -> Result<Value, String> {
    let token = std::env::var("KEEL_BROWSER_TOKEN").map_err(|_| "No headed renderer.")?;
    let link = Link { socket, chat: chat.to_owned(), token };
    request_socket(&link, "model_render", "model_render", params)
}

fn request_socket(link: &Link, method: &str, tool: &str, args: Value) -> Result<Value, String> {
    let socket = &link.socket;
    let mut stream = UnixStream::connect(socket).map_err(|e| {
        format!("browser.sock unavailable ({e}). Is Keel headed and the engine up?")
    })?;
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let mut req = json!({"id": 1, "method": method, "params": args});
    let token = if keel_proto::design_frames::TOOLS.contains(&tool) {
        let grant = keel_proto::design_frames::grant_path(socket, &link.token)
            .ok_or("No Design Frames capability for this chat.")?;
        let token = std::fs::read_to_string(grant).map_err(
            |_| "No active Design Frames grant. Run this tool during the originating chat's turn.",
        )?;
        if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid active Design Frames grant.".into());
        }
        token
    } else {
        link.token.clone()
    };
    if !token.is_empty() {
        req["token"] = json!(token);
    }
    if !link.chat.is_empty() {
        req["chat"] = json!(link.chat);
    }
    stream
        .write_all(format!("{req}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let mut reader = std::io::BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            "Keel's local tool did not answer in time".to_string()
        }
        _ => e.to_string(),
    })?;
    let reply: Value = serde_json::from_str(&line).map_err(|e| format!("bad sock reply: {e}"))?;
    if let Some(err) = reply.get("error") {
        return Err(err["message"]
            .as_str()
            .unwrap_or("browser error")
            .to_string());
    }
    Ok(reply.get("result").cloned().unwrap_or(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_every_tool_and_each_maps_to_a_method() {
        let all = Surface::DesignBank.tools();
        let names: Vec<_> = all
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, DESIGN);
        assert_eq!(Surface::DesignBank.name(), "keel-design-bank");
        assert_eq!(Surface::Browser.name(), "keel-browser");
        let tools = Surface::Browser.tools();
        let names: Vec<&str> = tools
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, BROWSER_TOOLS);
        let snapshot = tools.as_array().unwrap().iter()
            .find(|tool| tool["name"] == "browser_snapshot").unwrap();
        assert_eq!(
            snapshot["inputSchema"]["properties"]["mode"]["enum"],
            json!(BROWSER_SNAPSHOT_MODES),
        );
        assert_eq!(names.len(), METHODS.len());
        for (name, method) in names.iter().zip(METHODS) {
            assert_eq!(name.strip_prefix("browser_"), Some(*method));
        }
        for t in tools.as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object", "{t}");
            assert!(
                t["description"].as_str().unwrap().len() < 220,
                "keep {} short",
                t["name"]
            );
        }
        // Concise: the whole list, as the model sees it.
        assert!(
            tools.to_string().len() < 6500,
            "{}",
            tools.to_string().len()
        );
    }

    #[test]
    fn native_preview_is_one_actual_mcp_image_and_no_base64_in_metadata() {
        let response = frame_reply(json!({
            "frame":{"id":42,"name":"Fieldnote","x":2,"y":3},
            "crop":{"x":0,"y":0,"width":640,"height":400},
            "image_width":640,"image_height":400,
            "image_mime":"image/png","image_base64":"iVBORw0KGgo="
        }));
        let content = response["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(
            content[0],
            json!({"type":"image","data":"iVBORw0KGgo=","mimeType":"image/png"})
        );
        assert_eq!(content[1]["type"], "text");
        assert!(!content[1]["text"].as_str().unwrap().contains("iVBOR"));
        let metadata = &response["structuredContent"];
        assert_eq!(metadata["frame"]["id"], 42);
        assert_eq!(metadata["crop"]["height"], 400);
        assert!(metadata["image_base64"].is_null());
        assert!(metadata["image_mime"].is_null());
        assert_eq!(response["isError"], false);
    }

    #[test]
    fn screenshot_becomes_an_image_block() {
        let out = content(
            json!({"url": "http://a", "title": "A", "text": "", "open": true, "image_base64": "iVBOR"}),
        );
        assert_eq!(
            out[0],
            json!({"type": "image", "data": "iVBOR", "mimeType": "image/png"})
        );
        let text = out[1]["text"].as_str().unwrap();
        assert!(
            text.contains("http://a") && !text.contains("iVBOR"),
            "{text}"
        );
        // Page text is raw, the fields follow on one last line.
        let out = content(
            json!({"url": "http://a", "title": "A", "text": "- button \"Go\" [ref=e1]\n- link \"Home\" [ref=e2]", "open": false}),
        );
        let text = out[0]["text"].as_str().unwrap();
        assert!(
            text.starts_with("- button \"Go\" [ref=e1]\n- link"),
            "{text}"
        );
        assert_eq!(
            text.lines().last().unwrap(),
            r#"{"url":"http://a","title":"A","open":false}"#
        );
        let out = content(
            json!({"url": "http://a", "title": "A", "text": "", "open": true, "image_base64": "iVBOR", "saved_path": "/d/screenshots/1.png"}),
        );
        let lead = out[0]["text"].as_str().unwrap();
        assert!(
            lead.starts_with("Saved to /d/screenshots/1.png ")
                && lead.contains("shown to the user"),
            "{lead}"
        );
        assert_eq!(out[1]["type"], "image");
        assert!(
            out[2]["text"]
                .as_str()
                .unwrap()
                .contains("/d/screenshots/1.png")
        );
        let out = content(
            json!({"url": "http://a", "title": "A", "text": "", "open": false, "image_base64": "/9j/", "image_mime": "image/jpeg", "saved_path": "/d/full.png"}),
        );
        assert_eq!(
            out[1],
            json!({"type": "image", "data": "/9j/", "mimeType": "image/jpeg"})
        );
        assert!(!out[2]["text"].as_str().unwrap().contains("image_mime"));
        let out = content(json!({"url": null, "title": "", "text": "x", "open": false}));
        assert_eq!(out.as_array().unwrap().len(), 1);
        assert_eq!(out[0]["type"], "text");
    }
}
