//! Keel’s native agent profile and persistent folder layout.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const KEEL_HARNESS_DIR: &str = "harnesses/keel";

/// Project-local commands, skills and settings.
pub const PROJECT_AGENT_DIR: &str = ".keel";

/// System prompt for Keel’s native agent.
pub const KEEL_SYSTEM_PROMPT: &str = include_str!("../../../prompts/system.md").trim_ascii_end();

static AGENT_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keep existing Keel credentials and user skills in the same private profile.
pub fn set_agent_dir(data_dir: &Path) {
    let dir = KeelProfile::home(data_dir).join("agent");
    let _ = std::fs::create_dir_all(&dir);
    let _ = AGENT_DIR.set(dir);
}

pub fn agent_dir() -> Option<&'static Path> {
    AGENT_DIR.get().map(PathBuf::as_path)
}

/// Paths shared by the native agent, session store, and builtin skills.
pub struct KeelProfile;

impl KeelProfile {
    pub fn home(data_dir: &Path) -> PathBuf {
        data_dir.join(KEEL_HARNESS_DIR)
    }

    pub fn sessions_dir(data_dir: &Path) -> PathBuf {
        Self::home(data_dir).join("sessions")
    }
}
