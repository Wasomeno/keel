//! Explicit teammate deliveries. The normal agent keeps its Git-based Files card.
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) fn requires_completion(card: &Value) -> bool {
    matches!(card["component"].as_str(), Some("images" | "model" | "documents" | "video"))
        || (card["component"] == "dashboard" && card["sections"].as_array()
            .is_some_and(|sections| sections.iter().any(requires_completion)))
}

pub fn teammate_files(args: &Value) -> Result<String, String> {
    let paths = args["paths"]
        .as_array()
        .filter(|p| (1..=20).contains(&p.len()))
        .ok_or("Choose 1–20 finished files.")?;
    let mut files = Vec::new();
    for path in paths {
        let path = path
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or("Missing filename")?;
        let file = json!({"path":path});
        if !files.contains(&file) {
            files.push(file);
        }
    }
    Ok(json!({"component":"documents", "files":files, "delivery":true}).to_string())
}

fn owned_file(root: &Path, path: &Value) -> Result<PathBuf, String> {
    let name = path.as_str().ok_or("Missing output path")?;
    let source = root
        .join(name)
        .canonicalize()
        .map_err(|_| format!("Missing output: {name}"))?;
    if !source.starts_with(root) || !source.is_file() {
        return Err("Save the finished file inside this conversation's workspace.".into());
    }
    Ok(source)
}

/// The live modeling host discards the preceding GLB after each edit.
/// Pin the exact interactive data alongside this delivery's poster.
fn pin_scene(card: &mut Value) -> Result<(), String> {
    use keel_proto::modeling::{MAX_PREVIEW_BYTES, STATE_FILE, preview_name};
    let poster = Path::new(card["path"].as_str().ok_or("Missing scene poster")?);
    let board = poster.parent().ok_or("Missing board")?;
    let state = board.join(STATE_FILE);
    if !state.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= 8 * 1024 * 1024) {
        return Err("Invalid board state".into());
    }
    let bytes = std::fs::read(&state).map_err(|e| e.to_string())?;
    let scene: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let name = preview_name(scene["revision"].as_u64().ok_or("Missing revision")?);
    let preview = board.join(&name);
    if scene["preview"] != name || !preview.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() <= MAX_PREVIEW_BYTES)
    {
        return Err("Render an interactive scene before delivering it.".into());
    }
    let version = board.join(format!("delivery-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&version).map_err(|e| e.to_string())?;
    let image = version.join(poster.file_name().ok_or("Missing poster filename")?);
    std::fs::copy(poster, &image).map_err(|e| e.to_string())?;
    std::fs::copy(preview, version.join(name)).map_err(|e| e.to_string())?;
    std::fs::write(version.join(STATE_FILE), bytes).map_err(|e| e.to_string())?;
    card["path"] = json!(image);
    Ok(())
}

/// Keep revision copies outside Git workspaces. Opening yesterday's result should
/// not silently load today's bytes. Each output retains its original filename.
pub(super) fn prepare(root: &Path, spec: &Value, direct: bool) -> Result<Value, String> {
    let mut card = spec.clone();
    if direct && spec["component"] == "model" {
        pin_scene(&mut card)?;
        return Ok(card);
    }
    let kind = spec["component"].as_str().ok_or("Missing card type")?;
    if !matches!(kind, "images" | "documents" | "video" | "dashboard") {
        return Ok(card);
    }
    let root = root.canonicalize().map_err(|_| "Workspace unavailable")?;
    let mut sources = Vec::new();
    match kind {
        "dashboard" => {
            if let Some(sections) = card["sections"].as_array_mut() {
                for section in sections {
                    if section["component"] == "video" || section["component"] == "model" {
                        *section = prepare(&root, section, direct)?;
                    }
                }
            }
            return Ok(card);
        }
        "images" => {
            for path in spec["paths"].as_array().ok_or("Missing images")? {
                sources.push(owned_file(&root, path)?);
            }
        }
        "documents" => {
            for item in spec["files"].as_array().ok_or("Missing documents")? {
                sources.push(owned_file(&root, &item["path"])?);
            }
        }
        "video" => {
            sources.push(owned_file(&root, &spec["path"])?);
            if spec["poster"].is_string() {
                sources.push(owned_file(&root, &spec["poster"])?);
            }
        }
        _ => unreachable!(),
    }
    if sources.is_empty() {
        return Err("No output files found".into());
    }
    if direct {
        let version = root.join(format!(".keel-result-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&version).map_err(|e| format!("Could not save revision: {e}"))?;
        for (i, source) in sources.iter_mut().enumerate() {
            // Preserve relative links and assets in live HTML projects.
            if kind == "documents" && source.extension().and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("html") || s.eq_ignore_ascii_case("htm"))
            {
                continue;
            }
            let dir = version.join(i.to_string());
            std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
            let dest = dir.join(source.file_name().ok_or("Missing filename")?);
            std::fs::copy(&*source, &dest).map_err(|e| format!("Could not save revision: {e}"))?;
            *source = dest;
        }
    }
    match kind {
        "images" => {
            card["root"] = json!(root);
            card["paths"] = json!(sources);
        }
        "documents" => {
            card["root"] = json!(root);
            for (index, path) in sources.iter().enumerate() {
                card["files"][index]["path"] = json!(path);
            }
        }
        "video" => {
            card["path"] = json!(sources[0]);
            if let Some(poster) = sources.get(1) {
                card["poster"] = json!(poster);
            }
        }
        _ => unreachable!(),
    }
    Ok(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teammate_scene_retains_delivered_geometry() {
        use keel_proto::modeling::{STATE_FILE, preview_name};
        let board = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&board).unwrap();
        let poster = board.join(format!("render-{}.png", "b".repeat(64)));
        let model = board.join(preview_name(1));
        std::fs::write(&poster, "poster").unwrap();
        std::fs::write(board.join(STATE_FILE), json!({"preview":preview_name(1),"revision":1}).to_string()).unwrap();
        let spec = json!({"component":"model","path":poster});
        assert!(prepare(&board, &spec, true).is_err());
        std::fs::write(&model, "original").unwrap();
        let saved = prepare(&board, &spec, true).unwrap();
        std::fs::write(&model, "updated").unwrap();
        let dir = Path::new(saved["path"].as_str().unwrap()).parent().unwrap();
        assert!(keel_proto::modeling::is_saved_revision(dir));
        assert_eq!(std::fs::read_to_string(dir.join(preview_name(1))).unwrap(), "original");
        std::fs::remove_dir_all(board).unwrap();
    }

    #[test]
    fn teammate_revisions_survive_edits_and_reject_missing_outputs() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let path = root.join("report.csv");
        let spec = serde_json::from_str(&teammate_files(&json!({"paths":["report.csv"]})).unwrap())
            .unwrap();
        assert!(prepare(&root, &spec, true).is_err());
        std::fs::write(&path, "original").unwrap();
        let saved = prepare(&root, &spec, true).unwrap();
        std::fs::write(&path, "revision").unwrap();
        assert_eq!(
            std::fs::read_to_string(saved["files"][0]["path"].as_str().unwrap()).unwrap(),
            "original"
        );
        assert!(
            prepare(
                &root,
                &json!({"component":"images","paths":["missing.svg"]}),
                true
            )
            .is_err()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
