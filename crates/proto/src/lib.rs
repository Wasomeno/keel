//! Wire types and the sidebar view rules. No I/O.

pub mod automations;
pub mod bots;
pub mod command;
pub mod design_frames;
pub mod dotify;
pub mod effort;
pub mod event;
pub mod mcp;
pub mod modeling;
pub mod mr;
pub mod projects;
pub mod question;
pub mod rpc;
pub mod settings;
pub mod subagent;
pub mod view;

pub use command::{Attachment, UserCommand};
/// Largest original image Keel accepts from the composer (decimal MB).
pub const MAX_ATTACHMENT_SOURCE_BYTES: u64 = 100_000_000;
/// Per-image payload before base64 (10 images = at most 20 MB of base64).
pub const MAX_ATTACHMENT_VISION_BYTES: u64 = 1_500_000;
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 10;
pub use effort::{RETIRED_POTETO, migrate_effort};
pub use event::{
    AgentEvent, HarnessId, OUTPUT_TAIL, PermissionMode, PlanEntry, TokenUsage, ToolDiff,
    ToolOutcomeCounts, TurnStatus, VerificationCounts, output_tail,
};
pub use question::{
    Decision, OptionRole, QuestionKind, QuestionOption, RECEIPT_TOOL, Receipt, ToolAsk,
    UserInputAnswer, UserInputQuestion, flatten_args,
};
pub use rpc::{
    DocKind, FILE_CHANGED, RpcErrorBody, RpcErrorCode, RpcFailure, RpcRequest, RpcStreamItem,
    SubscribeEvent,
};
pub use settings::{
    BadgeStyle, DEFAULT_SOUND, HarnessPrefs, MAX_BACKGROUND_DIM, NotifySettings, SoundChoice,
    ThemeChoice, UiSettings,
};
pub use subagent::{SubagentCaps, SubagentRef, SubagentVisibility};
pub use view::{
    AttentionChat, ChatStatus, DisplayStatus, STALE_AFTER_MS, SpaceGroup, attention_sort,
    display_status, group_by_space,
};

/// Document formats that the Files pane can open directly.
pub fn document_type(path: &std::path::Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "pdf" => Some("PDF document"),
        "pptx" => Some("PowerPoint presentation"),
        "doc" | "docx" => Some("Word document"),
        "rtf" => Some("Rich text document"),
        "odt" => Some("OpenDocument text"),
        _ => None,
    }
}

pub use mcp::{
    BROWSER_MCP_NAME, BROWSER_TOOLS, DESIGN_BANK_MCP_NAME, DESIGN_BANK_TOOLS, UI_MCP_NAME, UI_TOOLS,
};

/// Trims trailing dots and ellipses (`.`, `…`) from progress labels, keeping meaningful internal punctuation.
pub fn trim_progress_label(raw: &str) -> &str {
    let mut s = raw.trim();
    while s.ends_with('.') || s.ends_with('…') {
        s = s.trim_end_matches(['.', '…']).trim();
    }
    s
}

/// Whether this is an exact native card name or a known Keel encoding of it.
pub fn is_ui_tool(name: &str) -> bool {
    mcp::ui_tool_name(name).is_some()
}

/// Inspection images go to the model only. Explicit image and scene cards
/// are separate UI parts, even when they use the same file as a preview.
pub fn is_private_image_inspection(name: &str) -> bool {
    if matches!(name, "view_image" | "model_preview" | "frame_preview")
        || design_frames::is_frame_preview_tool(name)
    {
        return true;
    }
    let name = name.strip_prefix("mcp__").unwrap_or(name);
    matches!(
        name.split_once("__"),
        Some((modeling::MCP_NAME | "keel_modeling", "model_preview"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_trailing_ellipses_and_dots_preserving_internal_punctuation() {
        assert_eq!(trim_progress_label("Thinking…"), "Thinking");
        assert_eq!(trim_progress_label("Thinking..."), "Thinking");
        assert_eq!(trim_progress_label("Thinking."), "Thinking");
        assert_eq!(trim_progress_label("Working…"), "Working");
        assert_eq!(trim_progress_label("Working..."), "Working");
        assert_eq!(
            trim_progress_label("Reading the on/off cycle logic..."),
            "Reading the on/off cycle logic"
        );
        assert_eq!(
            trim_progress_label("Reading the on/off cycle logic…"),
            "Reading the on/off cycle logic"
        );
        assert_eq!(
            trim_progress_label("Reading the on/off cycle logic."),
            "Reading the on/off cycle logic"
        );
        assert_eq!(
            trim_progress_label("Checking v1.2 config"),
            "Checking v1.2 config"
        );
        assert_eq!(
            trim_progress_label("Checking v1.2 config..."),
            "Checking v1.2 config"
        );
        assert_eq!(
            trim_progress_label("Running checks (0/4)..."),
            "Running checks (0/4)"
        );
    }
}
