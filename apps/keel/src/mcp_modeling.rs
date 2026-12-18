//! Chat-scoped Sculta MCP adapter. Successful edits are journaled before they
//! are acknowledged; a new run reconstructs the same scene and undo history.
mod animation;
mod environment;
use animation::Clip;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use keel_proto::modeling::{
    MAX_PREVIEW_BYTES, MCP_NAME, STATE_FILE, TOOLS, board_dir, preview_name,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const HISTORY_BYTES: u64 = 8 * 1024 * 1024;
const MAX_OPERATIONS: usize = 2048;
const MAX_CODE: usize = 256 * 1024;
const MAX_REPLY: u64 = 8 * 1024 * 1024;
const TOOL_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Serialize, Deserialize)]
struct Operation {
    tool: String,
    arguments: Value,
}

#[derive(Clone, Serialize, Deserialize)]
struct Scene {
    version: u8,
    workspace: PathBuf,
    revision: u64,
    preview: Option<String>,
    preview_sha256: Option<String>,
    operations: Vec<Operation>,
}

impl Scene {
    // Viewer settings follow checkpoints but are never sent to Sculta.
    fn setting(&self, tool: &str) -> Option<&Value> {
        let mut current = None;
        let mut checkpoints = std::collections::HashMap::new();
        for op in &self.operations {
            match (op.tool.as_str(), op.arguments["action"].as_str()) {
                (name, _) if name == tool => current = Some(&op.arguments),
                ("tx", Some("checkpoint")) => {
                    checkpoints.insert(op.arguments["tag"].as_str(), current);
                }
                ("tx", Some("rollback")) => {
                    if let Some(saved) = checkpoints.get(&op.arguments["tag"].as_str()) {
                        current = *saved;
                    }
                }
                _ => {}
            }
        }
        current
    }

    fn animation(&self) -> Result<Option<Clip>, String> {
        self.setting("animate").map_or(Ok(None), Clip::parse)
    }

    fn bake_preview(&self, path: &Path) -> Result<String, String> {
        let clip = self.animation()?;
        let settings = self.setting("environment");
        if clip.is_some() || settings.is_some() {
            if fs::metadata(path).map_err(|e| e.to_string())?.len() > MAX_PREVIEW_BYTES {
                return Err("Scene too large to animate.".into());
            }
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            fs::write(path, animation::bake(&bytes, clip.as_ref(), settings)?)
                .map_err(|e| e.to_string())?;
        }
        file_sha256(path)
    }

    fn empty(workspace: &Path) -> Self {
        Self {
            version: 1,
            workspace: workspace.to_owned(),
            revision: 0,
            preview: None,
            preview_sha256: None,
            operations: Vec::new(),
        }
    }

    fn load(board: &Path, workspace: &Path) -> Result<Self, String> {
        let file = match File::open(board.join(STATE_FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::empty(workspace));
            }
            Err(error) => return Err(format!("Could not open the 3D scene: {error}")),
        };
        let mut bytes = Vec::new();
        file.take(HISTORY_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Could not read the 3D scene: {e}"))?;
        if bytes.len() as u64 > HISTORY_BYTES {
            return Err("The 3D scene history is too large.".into());
        }
        let scene: Self = serde_json::from_slice(&bytes)
            .map_err(|e| format!("The 3D scene history is invalid: {e}"))?;
        if scene.version != 1
            || scene.operations.len() > MAX_OPERATIONS
            || scene.operations.iter().any(|op| {
                !matches!(op.tool.as_str(), "eval" | "tx" | "animate" | "environment")
                    || !op.arguments.is_object()
            })
            || scene
                .preview
                .as_ref()
                .is_some_and(|name| name != &preview_name(scene.revision))
            || scene.preview.is_some() != scene.preview_sha256.is_some()
        {
            return Err("The 3D scene history has an unsupported format.".into());
        }
        if scene.workspace != workspace {
            return Err("This 3D scene belongs to a different workspace. Reopen the original workspace to continue editing it.".into());
        }
        Ok(scene)
    }

    fn save(&self, board: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > HISTORY_BYTES {
            return Err("The 3D scene history is full.".into());
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = board.join(format!(".scene-{}-{stamp}.tmp", std::process::id()));
        let write = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&tmp, board.join(STATE_FILE))?;
            Ok(())
        })();
        if write.is_err() {
            let _ = fs::remove_file(tmp);
        }
        write.map_err(|e| format!("Could not save the 3D scene: {e}"))
    }
}

struct BoardLock(File);
impl BoardLock {
    fn acquire(board: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(board.join(".lock"))
            .map_err(|e| format!("Could not open the 3D scene lock: {e}"))?;
        // A nonblocking lock avoids two agents silently overwriting the same scene.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(
                "Another operation is editing this 3D scene. Try again after it finishes.".into(),
            );
        }
        Ok(Self(file))
    }
}
impl Drop for BoardLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

/// One request at a time, with a bounded response and a deadline. The
/// separate reader also lets us kill a stuck modeling operation.
struct Runtime {
    child: Child,
    input: ChildStdin,
    replies: Receiver<Result<String, String>>,
    next_id: u64,
}
impl Runtime {
    fn start(executable: &Path, workspace: &Path, board: &Path) -> Result<Self, String> {
        if !executable.is_file() {
            return Err("The bundled 3D engine is missing from this Keel installation.".into());
        }
        if !workspace.is_dir() {
            return Err("The workspace for this 3D scene no longer exists.".into());
        }
        let mut child = Command::new(executable)
            .arg("--root")
            .arg(workspace)
            .arg("--root")
            .arg(board)
            .current_dir(workspace)
            .env_remove("KEEL_BROWSER_TOKEN")
            .env_remove("SCULTA_MCP_ROOT")
            .env_remove("SCULTA_MCP_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start the bundled 3D engine: {e}"))?;
        let input = child.stdin.take().ok_or("The 3D engine has no input.")?;
        let output = child.stdout.take().ok_or("The 3D engine has no output.")?;
        let (tx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut bytes = Vec::new();
                let result = reader
                    .by_ref()
                    .take(MAX_REPLY + 1)
                    .read_until(b'\n', &mut bytes);
                let message = match result {
                    Ok(0) => break,
                    Ok(_) if bytes.len() as u64 > MAX_REPLY || bytes.last() != Some(&b'\n') => {
                        Err("The 3D engine returned an oversized response.".into())
                    }
                    Ok(_) => String::from_utf8(bytes)
                        .map_err(|_| "The 3D engine returned invalid UTF-8.".into()),
                    Err(error) => Err(format!("The 3D engine response failed: {error}")),
                };
                let failed = message.is_err();
                if tx.send(message).is_err() || failed {
                    break;
                }
            }
        });
        let mut runtime = Self {
            child,
            input,
            replies,
            next_id: 1,
        };
        runtime.request("initialize", json!({"protocolVersion":"2024-11-05", "capabilities":{}, "clientInfo":{"name":"keel-modeling","version":"1"}}))?;
        Ok(runtime)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        serde_json::to_writer(
            &mut self.input,
            &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
        )
        .map_err(|e| format!("Could not send to the 3D engine: {e}"))?;
        self.input
            .write_all(b"\n")
            .and_then(|()| self.input.flush())
            .map_err(|e| format!("Could not send to the 3D engine: {e}"))?;
        let line = self
            .replies
            .recv_timeout(TOOL_TIMEOUT)
            .map_err(|_| "The 3D engine stopped responding.".to_string())??;
        let response: Value =
            serde_json::from_str(&line).map_err(|_| "The 3D engine returned invalid JSON.")?;
        if response["id"].as_u64() != Some(id) {
            return Err("The 3D engine returned a mismatched response.".into());
        }
        if let Some(error) = response.get("error") {
            return Err(format!("The 3D engine rejected the request: {error}"));
        }
        response
            .get("result")
            .cloned()
            .ok_or_else(|| "The 3D engine returned no result.".into())
    }

    fn call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.request("tools/call", json!({"name":name,"arguments":arguments}))
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Host {
    socket: PathBuf,
    chat: String,
    board: PathBuf,
    workspace: PathBuf,
    executable: PathBuf,
    runtime: Option<Runtime>,
    loaded_revision: Option<u64>,
}
impl Host {
    fn new(data_dir: &Path, chat: &str, workspace: &Path) -> Result<Self, String> {
        let board = board_dir(data_dir, chat).ok_or("The 3D canvas needs a valid chat ID.")?;
        let workspace = fs::canonicalize(workspace)
            .map_err(|e| format!("Could not open the workspace for 3D modeling: {e}"))?;
        let executable = engine_executable()?;
        Ok(Self {
            socket: data_dir.join("browser.sock"),
            chat: chat.to_owned(),
            board,
            workspace,
            executable,
            runtime: None,
            loaded_revision: None,
        })
    }

    fn render_environment(&self, params: Value) -> Result<Value, String> {
        let response = crate::mcp_browser::render_model(self.socket.clone(), &self.chat, params)?;
        let data = response["image_base64"]
            .as_str()
            .ok_or("Missing canvas image.")?;
        let bytes = STANDARD.decode(data).map_err(|_| "Invalid canvas image.")?;
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.len() as u64 > MAX_REPLY {
            return Err("Invalid canvas PNG.".into());
        }
        let path = self
            .board
            .join(format!("render-{:x}.png", Sha256::digest(&bytes)));
        fs::write(&path, bytes).map_err(|e| e.to_string())?;
        Ok(
            json!({"content":[{"type":"text","text":format!("For keel-ui__show_model use path {}",path.display())},{"type":"image","mimeType":"image/png","data":data}],"isError":false}),
        )
    }

    fn restore(&mut self, scene: &Scene) -> Result<(), String> {
        if self.loaded_revision == Some(scene.revision) && self.runtime.is_some() {
            return Ok(());
        }
        let mut runtime = Runtime::start(&self.executable, &self.workspace, &self.board)?;
        for operation in &scene.operations {
            if matches!(operation.tool.as_str(), "animate" | "environment") {
                continue;
            }
            let reply = runtime.call(&operation.tool, operation.arguments.clone())?;
            if reply["isError"] == true {
                return Err(format!(
                    "Could not restore the saved 3D scene: {}",
                    result_text(&reply)
                ));
            }
        }
        // Imported project files can change between turns. Never silently
        // reconstruct a different scene while showing an old saved preview.
        if let Some(expected) = &scene.preview_sha256 {
            let verify = self
                .board
                .join(format!(".restore-{}.glb", std::process::id()));
            let result = runtime.call("export", json!({"path":verify, "scene":true}));
            let actual = match result {
                Ok(reply) if reply["isError"] != true => scene.bake_preview(&verify),
                _ => Err("Could not reconstruct the saved 3D preview.".into()),
            };
            let _ = fs::remove_file(verify);
            if actual.as_deref() != Ok(expected.as_str()) {
                return Err("The saved 3D scene could not be reproduced. An imported file may have changed; the previous preview was preserved.".into());
            }
        }
        self.runtime = Some(runtime);
        self.loaded_revision = Some(scene.revision);
        Ok(())
    }

    fn invoke(&mut self, name: &str, mut args: Value) -> Result<Value, String> {
        let object = args
            .as_object_mut()
            .ok_or("Tool arguments must be an object.")?;
        object.remove("label");
        let upstream = match name {
            "model_eval" => {
                only_keys(object, &["code", "strict"])?;
                let code = object
                    .get("code")
                    .and_then(Value::as_str)
                    .ok_or("A Sculta-Pipe code string is required.")?;
                if code.len() > MAX_CODE {
                    return Err("The modeling command is too large.".into());
                }
                "eval"
            }
            "model_inspect" => {
                only_keys(object, &["topic", "part", "lint"])?;
                "inspect"
            }
            "model_tx" => {
                only_keys(object, &["action", "tag"])?;
                if !object
                    .get("action")
                    .and_then(Value::as_str)
                    .is_some_and(|action| {
                        matches!(action, "checkpoint" | "rollback" | "undo" | "reset")
                    })
                {
                    return Err("Choose checkpoint, rollback, undo, or reset.".into());
                }
                if object
                    .get("tag")
                    .is_some_and(|tag| !tag.is_null() && !tag.is_string())
                {
                    return Err("The checkpoint tag must be a string.".into());
                }
                "tx"
            }
            "model_environment" => {
                environment::validate(&args)?;
                "environment"
            }
            "model_animate" => {
                Clip::parse(&args)?;
                "animate"
            }
            "model_export" => {
                let animated = object.remove("animated").unwrap_or(Value::Bool(false));
                if animated == true {
                    only_keys(object, &["path", "scene"])?;
                    if object.get("scene") != Some(&Value::Bool(true))
                        || !object
                            .get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|p| p.to_ascii_lowercase().ends_with(".glb"))
                    {
                        return Err("Animated export needs scene=true and one .glb path.".into());
                    }
                    validate_outputs(&self.workspace, object)?;
                    "animated_export"
                } else if animated == false {
                    only_keys(object, &["path", "paths", "part", "scene", "size", "view"])?;
                    validate_size(object)?;
                    validate_outputs(&self.workspace, object)?;
                    "export"
                } else {
                    return Err("animated must be a boolean.".into());
                }
            }
            "model_preview" => {
                only_keys(object, &["size", "view", "time"])?;
                validate_size(object)?;
                "preview"
            }
            _ => return Err(format!("Unknown modeling tool: {name}")),
        };
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.board)
            .map_err(|e| format!("Could not create the 3D scene folder: {e}"))?;
        let _lock = BoardLock::acquire(&self.board)?;
        let scene = Scene::load(&self.board, &self.workspace)?;
        let undo_setting = upstream == "tx"
            && args["action"] == "undo"
            && scene
                .operations
                .last()
                .is_some_and(|op| matches!(op.tool.as_str(), "animate" | "environment"));
        let writes = matches!(upstream, "eval" | "tx" | "animate" | "environment");
        let mut next = scene.clone();
        if writes {
            if next.operations.len() >= MAX_OPERATIONS {
                return Err("The 3D scene history is full.".into());
            }
            next.revision = next
                .revision
                .checked_add(1)
                .ok_or("The 3D scene revision overflowed.")?;
            if undo_setting {
                next.operations.pop();
            } else {
                next.operations.push(Operation {
                    tool: upstream.into(),
                    arguments: args.clone(),
                });
            }
            // Refuse before changing the engine if the history cannot be saved.
            if serde_json::to_vec(&next).map_err(|e| e.to_string())?.len() as u64 > HISTORY_BYTES {
                return Err("The 3D scene history is full.".into());
            }
        }
        if upstream == "tx" && args["action"] == "reset" {
            // Reset must also work if an imported source file has disappeared
            // and the previous scene can no longer be replayed.
            next.operations.clear();
            next.preview = None;
            next.preview_sha256 = None;
            next.save(&self.board)?;
            self.runtime = None;
            self.loaded_revision = None;
            if let Some(old) = scene.preview {
                let _ = fs::remove_file(self.board.join(old));
            }
            return Ok(
                json!({"content":[{"type":"text","text":"OK scene reset"}],"isError":false}),
            );
        }
        self.restore(&scene)?;
        if upstream == "animated_export" {
            scene
                .animation()?
                .ok_or("Create an animation before exporting an animated GLB.")?;
            let source = self
                .board
                .join(scene.preview.as_ref().ok_or("Missing animated preview.")?);
            let path = self.workspace.join(args["path"].as_str().unwrap());
            let bytes = fs::read(source).map_err(|e| e.to_string())?;
            if Some(format!("{:x}", Sha256::digest(&bytes))) != scene.preview_sha256 {
                return Err("Saved animation changed. Recreate the clip before exporting.".into());
            }
            // Write beside the destination, then replace it without following symlinks.
            let tmp = path.with_extension(format!("glb.{}.tmp", std::process::id()));
            let mut file = File::create_new(&tmp).map_err(|e| e.to_string())?;
            if let Err(error) = file.write_all(&bytes).and_then(|_| fs::rename(&tmp, &path)) {
                let _ = fs::remove_file(tmp);
                return Err(error.to_string());
            }
            return Ok(
                json!({"content":[{"type":"text","text":format!("Exported animated GLB to {}",path.display())}],"isError":false}),
            );
        }
        let preview_png = self.board.join(".agent-preview.png");
        let time = if upstream == "preview" {
            args.as_object_mut().unwrap().remove("time")
        } else {
            None
        };
        let (remote, call_args) = if upstream == "preview" {
            let mut args = args;
            args["path"] = json!(preview_png);
            args["scene"] = json!(true);
            ("export", args)
        } else {
            (upstream, args)
        };
        let mut fallback = None;
        if upstream == "preview"
            && scene.setting("environment").is_some()
            && scene.preview.is_some()
        {
            if let Some(t) = &time {
                scene
                    .animation()?
                    .ok_or("No animation to preview.")?
                    .pose(t.as_f64().ok_or("Time must be in seconds.")?)?;
            }
            let params = json!({"revision":scene.revision, "view":call_args["view"], "size":call_args["size"], "time":time});
            match self.render_environment(params) {
                Ok(result) => return Ok(result),
                Err(error) => fallback = Some(error),
            }
        }
        let response = if upstream == "environment" || undo_setting {
            Ok(
                json!({"content":[{"type":"text","text":if undo_setting {"OK viewer change undone"} else {"OK environment updated"}}],"isError":false}),
            )
        } else if upstream == "animate" {
            Ok(
                json!({"content":[{"type":"text","text":if next.animation()?.is_some() {"OK animation updated"} else {"OK animation cleared"}}],"isError":false}),
            )
        } else if let Some(time) = time {
            let clip = scene.animation()?.ok_or("No animation to preview.")?;
            let code = clip.pose(time.as_f64().ok_or("Time must be in seconds.")?)?;
            // Discard the posed runtime even on error. The next call restores
            // the unchanged scene, including the original Sculta undo stack.
            let mut posed = self.runtime.take().unwrap();
            self.loaded_revision = None;
            let edit = posed.call("eval", json!({"code":code, "strict":true}))?;
            if edit["isError"] == true {
                return Ok(edit);
            }
            posed.call(remote, call_args)
        } else {
            self.runtime.as_mut().unwrap().call(remote, call_args)
        };
        // Keep the exact render the agent reviewed for historical chat cards.
        let mut response = response;
        if upstream == "preview" {
            if let Ok(result) = &mut response
                && result["isError"] != true
                && let Some(content) = result["content"].as_array_mut()
                && let Ok(hash) = file_sha256(&preview_png)
            {
                let path = self.board.join(format!("render-{hash}.png"));
                if fs::rename(&preview_png, &path).is_ok() {
                    content.push(json!({"type":"text","text":format!("For keel-ui__show_model use path {}",path.display())}));
                }
            }
            let _ = fs::remove_file(preview_png);
        }
        let mut result = match response {
            Ok(result) => result,
            Err(error) => {
                self.runtime = None;
                self.loaded_revision = None;
                return Err(error);
            }
        };
        if let Some(error) = fallback
            && let Some(content) = result["content"].as_array_mut()
        {
            content.insert(0,json!({"type":"text","text":format!("Geometry-only preview. Environment rendering unavailable ({error}). Do not claim the lighting or scenery was verified.")}));
        }
        if upstream == "inspect"
            && let Some(settings) = scene.setting("environment")
            && let Some(content) = result["content"].as_array_mut()
        {
            content.push(json!({"type":"text","text":format!("Environment: {settings}")}));
        }
        if upstream == "inspect"
            && let Some(clip) = scene.animation()?
            && let Some(content) = result["content"].as_array_mut()
        {
            content.push(json!({"type":"text","text":format!("Animation (geometry inspection uses rest pose): {}", json!(clip))}));
        }
        if !writes || result["isError"] == true {
            return Ok(result);
        }

        let preview = self.board.join(preview_name(next.revision));
        let snapshot = self
            .runtime
            .as_mut()
            .unwrap()
            .call("export", json!({"path":preview, "scene":true}));
        let valid = matches!(&snapshot, Ok(reply) if reply["isError"] != true)
            && fs::metadata(&preview).is_ok_and(|m| m.is_file() && m.len() <= MAX_PREVIEW_BYTES);
        let hash = if valid {
            next.bake_preview(&preview)
        } else {
            Err("Could not export the animated scene.".into())
        };
        if let Err(error) = &hash
            && (upstream == "animate"
                || next.animation()?.is_some()
                || (valid && next.setting("environment").is_some()))
        {
            self.runtime = None;
            self.loaded_revision = None;
            let _ = fs::remove_file(&preview);
            return Err(format!(
                "Edit not saved. {error} Clear the clip before removing animated parts."
            ));
        }
        if valid {
            next.preview = Some(preview_name(next.revision));
            next.preview_sha256 = hash.ok();
            if next.preview_sha256.is_none() {
                next.preview = None;
                let _ = fs::remove_file(&preview);
            }
        } else {
            let _ = fs::remove_file(&preview);
            next.preview = None;
            next.preview_sha256 = None;
        }
        if next.preview.is_none()
            && !result_text(&result).contains("parts=0")
            && let Some(content) = result["content"].as_array_mut()
        {
            content.push(json!({"type":"text","text":"The edit succeeded, but the canvas preview could not be refreshed."}));
        }
        if let Err(error) = next.save(&self.board) {
            let _ = fs::remove_file(preview);
            self.runtime = None;
            self.loaded_revision = None;
            return Err(format!("The edit was not saved. {error}"));
        }
        if snapshot.is_err() {
            self.runtime = None;
            self.loaded_revision = None;
        } else {
            self.loaded_revision = Some(next.revision);
        }
        if let Some(old) = scene.preview {
            let _ = fs::remove_file(self.board.join(old));
        }
        Ok(result)
    }
}

fn only_keys(object: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("Unknown modeling argument: {key}"));
    }
    Ok(())
}

fn file_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut bytes = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut bytes).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        hash.update(&bytes[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn validate_size(args: &serde_json::Map<String, Value>) -> Result<(), String> {
    if let Some(size) = args.get("size").filter(|v| !v.is_null())
        && !size.as_u64().is_some_and(|n| (64..=1024).contains(&n))
    {
        return Err("Preview size must be an integer from 64 to 1024 pixels.".into());
    }
    Ok(())
}

fn validate_outputs(workspace: &Path, args: &serde_json::Map<String, Value>) -> Result<(), String> {
    let mut paths = Vec::new();
    if let Some(path) = args.get("path").filter(|v| !v.is_null()) {
        paths.push(path.as_str().ok_or("Export path must be a string.")?);
    }
    if let Some(many) = args.get("paths").filter(|v| !v.is_null()) {
        for path in many.as_array().ok_or("Export paths must be an array.")? {
            paths.push(path.as_str().ok_or("Each export path must be a string.")?);
        }
    }
    for raw in paths {
        let path = Path::new(raw);
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            workspace.join(path)
        };
        let parent = path.parent().ok_or("Export needs a workspace file path.")?;
        let parent = fs::canonicalize(parent).map_err(|_| "The export folder does not exist.")?;
        if !parent.starts_with(workspace) {
            return Err("Export paths must stay inside this workspace.".into());
        }
        if fs::symlink_metadata(&path).is_ok() {
            let real = fs::canonicalize(&path).map_err(|_| "Export path is an invalid symlink.")?;
            if !real.starts_with(workspace) {
                return Err("Export paths must stay inside this workspace.".into());
            }
        }
    }
    Ok(())
}

fn result_text(value: &Value) -> &str {
    value["content"]
        .as_array()
        .and_then(|content| content.first())
        .and_then(|first| first["text"].as_str())
        .unwrap_or("Unknown modeling error")
}

fn engine_executable() -> Result<PathBuf, String> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let platform = "macos-aarch64";
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    let platform = "macos-x86_64";
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64")
    )))]
    return Err("The bundled 3D engine is currently available on macOS.".into());
    #[cfg(target_os = "macos")]
    {
        let bundle = std::env::current_exe().ok().and_then(|exe| {
            exe.parent()?
                .parent()
                .map(|p| p.join("Resources/sculta").join(platform).join("sculta-mcp"))
        });
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/vendor/sculta")
            .join(platform)
            .join("sculta-mcp");
        bundle
            .into_iter()
            .chain(std::iter::once(source))
            .find(|p| p.is_file())
            .ok_or_else(|| "The bundled 3D engine is missing from this Keel installation.".into())
    }
}

fn tools() -> Value {
    json!([
        {"name":TOOLS[0],"description":"Create or edit the current chat's 3D scene with Sculta-Pipe. Use units(\"mm\") for millimeters; otherwise units default to meters. Example: part = box(30, 20, 5). Assign edits back to named parts. Geometry is strict and transactional by default. The canvas updates after a successful edit. Use model_export separately to write files.","inputSchema":{"type":"object","properties":{"code":{"type":"string","maxLength":262144},"strict":{"type":"boolean"}},"required":["code"],"additionalProperties":false}},
        {"name":TOOLS[1],"description":"Inspect the 3D scene, its geometry invariants, a named part, or a Sculta-Pipe topic. Use topic scene, curves, deform, uv, or remesh to discover specialized modeling operations.","inputSchema":{"type":"object","properties":{"topic":{"type":"string","enum":["scene","curves","deform","uv","normals","remesh"]},"part":{"type":"string"},"lint":{"type":"boolean"}},"additionalProperties":false}},
        {"name":TOOLS[2],"description":"Checkpoint, roll back, undo, or reset this chat's 3D scene. A successful operation updates the canvas.","inputSchema":{"type":"object","properties":{"action":{"type":"string","enum":["checkpoint","rollback","undo","reset"]},"tag":{"type":"string"}},"required":["action"],"additionalProperties":false}},
        {"name":TOOLS[3],"description":"Export the scene to workspace files such as GLB, STL, 3MF, STEP, PNG, or SVG. Set scene=true to include all named parts. For an animated GLB set animated=true, scene=true and one .glb path. Other exports use the rest pose.","inputSchema":{"type":"object","properties":{"animated":{"type":"boolean"},"path":{"type":"string"},"paths":{"type":"array","items":{"type":"string"}},"part":{"type":"string"},"scene":{"type":"boolean"},"size":{"type":"integer","minimum":64,"maximum":1024},"view":{"type":"string","enum":["quad","front","back","right","left","top","iso"]}},"additionalProperties":false}},
        {"name":TOOLS[4],"description":"Render the current 3D scene as an inline PNG for visual inspection without saving a workspace file. Pass time in seconds for an animated pose.","inputSchema":{"type":"object","properties":{"time":{"type":"number","minimum":0},"size":{"type":"integer","minimum":64,"maximum":1024},"view":{"type":"string","enum":["quad","front","back","right","left","top","iso"]}},"additionalProperties":false}},
        {"name":TOOLS[5],"description":"Replace the scene animation. Tracks run together for duration seconds, applied in order. Use Sculta world axes and units. Empty tracks clear motion.","inputSchema":animation::schema()},
        {"name":TOOLS[6],"description":"Replace viewer settings with a preset and optional overrides. Colors use #RRGGBB. Use canvas to reset. Environment does not modify geometry. Review with model_preview.","inputSchema":environment::schema()}
    ])
}

pub fn run(data_dir: &Path, chat: &str, workspace: &Path) -> i32 {
    let mut host = match Host::new(data_dir, chat, workspace) {
        Ok(host) => host,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let response = match message["method"].as_str().unwrap_or("") {
            "initialize" => {
                json!({"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":MCP_NAME,"version":env!("CARGO_PKG_VERSION")}}})
            }
            "ping" => json!({"result":{}}),
            "tools/list" => json!({"result":{"tools":tools()}}),
            "tools/call" => {
                let name = message["params"]["name"].as_str().unwrap_or("");
                let args = message["params"]
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match host.invoke(name, args) {
                    Ok(result) => json!({"result":result}),
                    Err(error) => {
                        json!({"result":{"content":[{"type":"text","text":error}],"isError":true}})
                    }
                }
            }
            _ => json!({"error":{"code":-32601,"message":"Method not found"}}),
        };
        let mut response = response;
        response["jsonrpc"] = json!("2.0");
        response["id"] = id;
        if serde_json::to_writer(&mut stdout, &response).is_err()
            || writeln!(stdout).is_err()
            || stdout.flush().is_err()
        {
            break;
        }
    }
    0
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn fixture() -> (PathBuf, PathBuf) {
        static NEXT_FIXTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let sequence = NEXT_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "keel-modeling-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        (root, fs::canonicalize(workspace).unwrap())
    }

    #[test]
    fn environment_settings_persist_validate_and_follow_transactions() {
        let (root, workspace) = fixture();
        let chat = "c49e8ca7-d171-4d99-80b1-07d89f85d427";
        let mut host = Host::new(&root, chat, &workspace).unwrap();
        for bad in [
            json!({}),
            json!({"preset":"nope"}),
            json!({"preset":"canvas","fog":2}),
            json!({"preset":"night","grid":1}),
            json!({"preset":"studio","background":"red"}),
            json!({"preset":"daylight","url":"file:///tmp/a"}),
        ] {
            assert!(host.invoke("model_environment", bad).is_err());
        }
        assert!(!host.board.join(STATE_FILE).exists());
        let settings = json!({"preset":"golden-hour","ground":"asphalt","grid":false,"fog":0.08});
        host.invoke("model_eval", json!({"code":"thing = box(1,2,3)"}))
            .unwrap();
        host.invoke("model_environment", settings.clone()).unwrap();
        let scene = Scene::load(&host.board, &workspace).unwrap();
        let bytes = fs::read(host.board.join(scene.preview.unwrap())).unwrap();
        let end = 20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let doc: Value = serde_json::from_slice(&bytes[20..end]).unwrap();
        assert_eq!(doc["scenes"][0]["extras"]["keelEnvironment"], settings);
        drop(host);
        let mut host = Host::new(&root, chat, &workspace).unwrap();
        let preview = host.invoke("model_preview", json!({"size":128})).unwrap();
        assert!(
            preview["content"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["type"] == "image")
        );
        host.invoke("model_tx", json!({"action":"checkpoint","tag":"sunset"}))
            .unwrap();
        host.invoke("model_environment", json!({"preset":"night"}))
            .unwrap();
        host.invoke("model_tx", json!({"action":"undo"})).unwrap();
        assert_eq!(
            Scene::load(&host.board, &workspace)
                .unwrap()
                .setting("environment"),
            Some(&settings)
        );
        host.invoke("model_environment", json!({"preset":"studio"}))
            .unwrap();
        host.invoke("model_tx", json!({"action":"rollback","tag":"sunset"}))
            .unwrap();
        assert_eq!(
            Scene::load(&host.board, &workspace)
                .unwrap()
                .setting("environment"),
            Some(&settings)
        );
        host.invoke("model_tx", json!({"action":"reset"})).unwrap();
        assert!(
            Scene::load(&host.board, &workspace)
                .unwrap()
                .setting("environment")
                .is_none()
        );
        drop(host);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn animated_scene_replays_previews_and_exports_without_changing_rest_pose() {
        let (root, workspace) = fixture();
        let chat = "c49e8ca7-d171-4d99-80b1-07d89f85d427";
        let mut host = Host::new(&root, chat, &workspace).unwrap();
        let made = host.invoke("model_eval", json!({"code":"units(\"mm\")\nblade = box(40,10,4,at=(30,0,0))\nbase = box(6,6,6)"})).unwrap();
        assert_eq!(made["isError"], false);
        let clip = json!({"duration":2,"loop":true,"tracks":[
            {"target":"blade","axis":"z","property":"rotation","pivot":[10,0,0],"values":[0,360]},
            {"target":"blade","axis":"z","property":"translation","values":[0,10,0],"easing":"ease-in-out"}
        ]});
        let mut bad = clip.clone();
        bad["tracks"][0]["target"] = json!("absent");
        assert!(host.invoke("model_animate", bad).is_err());
        assert_eq!(
            host.invoke("model_animate", clip).unwrap()["isError"],
            false
        );
        let state = host.board.join(STATE_FILE);
        let before = fs::read(&state).unwrap();
        let mut host = Host::new(&root, chat, &workspace).unwrap();
        let mut render = |time: f64| {
            let reply = host
                .invoke(
                    "model_preview",
                    json!({"time":time,"view":"top","size":256}),
                )
                .unwrap();
            reply["content"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["type"] == "image")
                .unwrap()["data"]
                .clone()
        };
        assert_ne!(render(0.), render(0.5));
        assert_eq!(before, fs::read(&state).unwrap());
        assert!(host.invoke("model_preview", json!({"time":3})).is_err());
        let export = json!({"path":"motion.glb","animated":true,"scene":true});
        assert_eq!(
            host.invoke("model_export", export.clone()).unwrap()["isError"],
            false
        );
        let bytes = fs::read(workspace.join("motion.glb")).unwrap();
        let end = 20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let doc: Value = serde_json::from_slice(&bytes[20..end]).unwrap();
        assert_eq!(
            doc["animations"][0]["channels"].as_array().unwrap().len(),
            2
        );
        assert_eq!(doc["scenes"][0]["extras"]["keelLoop"], true);
        assert!(
            host.invoke(
                "model_export",
                json!({"path":"../out.glb","animated":true,"scene":true})
            )
            .is_err()
        );
        assert!(
            host.invoke("model_eval", json!({"code":"del(\"blade\")"}))
                .is_err()
        );
        host.invoke("model_tx", json!({"action":"undo"})).unwrap();
        assert!(host.invoke("model_export", export).is_err());
        assert!(result_text(&host.invoke("model_inspect", json!({})).unwrap()).contains("blade:"));
        drop(host);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scene_survives_restarts_and_other_hosts_do_not_overwrite_it() {
        let (root, workspace) = fixture();
        let profile = root.join("profile");
        let chat = "c49e8ca7-d171-4d99-80b1-07d89f85d427";
        let mut first = Host::new(&profile, chat, &workspace).unwrap();
        let made = first
            .invoke(
                "model_eval",
                json!({"code":"units(\"mm\")\npart = box(30, 20, 5)"}),
            )
            .unwrap();
        assert_eq!(made["isError"], false);
        let saved = Scene::load(&first.board, &workspace).unwrap();
        assert_eq!(saved.revision, 1);
        assert!(first.board.join(saved.preview.unwrap()).is_file());
        let image = first.invoke("model_preview", json!({"size":256})).unwrap();
        assert!(
            image["content"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["type"] == "image")
        );

        let render = image["content"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|item| {
                item["text"]
                    .as_str()?
                    .strip_prefix("For keel-ui__show_model use path ")
            })
            .expect("model_preview must return a saved poster");
        assert!(Path::new(render).is_file());
        assert!(
            keel_engine::ui_call("show_model", &json!({"title":"Box","path":render}))
                .unwrap()
                .is_ok()
        );

        let mut second = Host::new(&profile, chat, &workspace).unwrap();
        let inspected = second.invoke("model_inspect", json!({})).unwrap();
        assert!(result_text(&inspected).contains("part:"));
        assert_eq!(
            second.invoke("model_tx", json!({"action":"undo"})).unwrap()["isError"],
            false
        );
        let refreshed = first.invoke("model_inspect", json!({})).unwrap();
        assert!(!result_text(&refreshed).contains("part:"));
        assert!(
            Scene::load(&first.board, &workspace)
                .unwrap()
                .preview
                .is_none()
        );
        drop(first);
        drop(second);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fused_exports_and_workspace_escape_are_rejected_before_a_scene_edit() {
        let (root, workspace) = fixture();
        let mut host = Host::new(
            &root.join("profile"),
            "c49e8ca7-d171-4d99-80b1-07d89f85d427",
            &workspace,
        )
        .unwrap();
        assert!(
            host.invoke(
                "model_eval",
                json!({"code":"part = box(1, 1, 1)","out":["x.glb"]})
            )
            .is_err()
        );
        assert!(!host.board.join(STATE_FILE).exists());
        assert!(
            host.invoke("model_export", json!({"path":"../outside.glb"}))
                .is_err()
        );
        std::os::unix::fs::symlink(&root, workspace.join("outside")).unwrap();
        assert!(
            host.invoke("model_export", json!({"path":"outside/escape.glb"}))
                .is_err()
        );
        drop(host);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn modeling_mismatched_replay_preserves_preview_and_can_be_reset() {
        let (root, workspace) = fixture();
        let profile = root.join("profile");
        let chat = "c49e8ca7-d171-4d99-80b1-07d89f85d427";
        let mut host = Host::new(&profile, chat, &workspace).unwrap();
        assert_eq!(
            host.invoke("model_eval", json!({"code":"part = box(1, 1, 1)"}))
                .unwrap()["isError"],
            false
        );
        let mut scene = Scene::load(&host.board, &workspace).unwrap();
        let preview = host.board.join(scene.preview.clone().unwrap());
        scene.preview_sha256 = Some("0".repeat(64));
        scene.save(&host.board).unwrap();
        drop(host);
        let mut restored = Host::new(&profile, chat, &workspace).unwrap();
        assert!(restored.invoke("model_inspect", json!({})).is_err());
        assert!(preview.is_file());
        assert_eq!(
            restored
                .invoke("model_tx", json!({"action":"reset"}))
                .unwrap()["isError"],
            false
        );
        assert!(!preview.exists());
        assert!(
            Scene::load(&restored.board, &workspace)
                .unwrap()
                .operations
                .is_empty()
        );
        drop(restored);
        fs::remove_dir_all(root).unwrap();
    }
}
