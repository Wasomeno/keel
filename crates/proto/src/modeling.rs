//! Shared identities and paths for a chat's agent-driven 3D canvas.

use std::path::{Path, PathBuf};

pub const MCP_NAME: &str = "keel-modeling";
pub const TOOLS: [&str; 7] = [
    "model_eval",
    "model_inspect",
    "model_tx",
    "model_export",
    "model_preview",
    "model_animate",
    "model_environment",
];
pub const STATE_FILE: &str = "scene.json";
pub const MAX_PREVIEW_BYTES: u64 = 128 * 1024 * 1024;

/// The chat ID must be a UUID, so a supplied ID cannot escape the profile or
/// alias another chat's board through path syntax.
pub fn board_dir(data_dir: &Path, chat: &str) -> Option<PathBuf> {
    let id = uuid::Uuid::parse_str(chat).ok()?;
    Some(data_dir.join("modeling").join(id.simple().to_string()))
}

/// A preview reference in a saved scene is a filename chosen by the host,
/// never a model-provided path.
pub fn preview_name(revision: u64) -> String {
    format!("preview-{revision}.glb")
}

/// A delivered 3D revision belongs directly under its chat board.
pub fn is_saved_revision(path: &Path) -> bool {
    path.file_name().and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("delivery-"))
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_paths_are_scoped_to_a_canonical_chat_id() {
        let root = Path::new("/profile");
        assert_eq!(
            board_dir(root, "c49e8ca7-d171-4d99-80b1-07d89f85d427"),
            Some(root.join("modeling/c49e8ca7d1714d9980b107d89f85d427"))
        );
        assert!(board_dir(root, "../../other").is_none());
    }
}
