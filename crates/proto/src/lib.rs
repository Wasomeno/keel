//! Wire types and the sidebar view rules. No I/O.

pub mod automations;
pub mod bots;
pub mod command;
pub mod design_frames;
pub mod dotify;
pub mod effort;
pub mod event;
pub mod mr;
pub mod projects;
pub mod question;
pub mod rpc;
pub mod settings;
pub mod subagent;
pub mod view;

pub use command::{Attachment, UserCommand};
pub use effort::{RETIRED_POTETO, migrate_effort};
pub use event::{
    AgentEvent, HarnessId, OUTPUT_TAIL, PermissionMode, PlanEntry, TokenUsage, ToolDiff,
    TurnStatus, output_tail,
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

/// Built-in MCP identities shared by registrations and the desktop UI.
pub const BROWSER_MCP_NAME: &str = "keel-browser";
pub const DESIGN_BANK_MCP_NAME: &str = "keel-design-bank";

/// Tools advertised by the built-in Design Bank MCP.
pub const DESIGN_BANK_TOOLS: [&str; 4] = [
    "design_search",
    "design_view",
    "design_inspect",
    "design_save",
];

/// Tools the `keel-ui` MCP server advertises. A harness may prefix the name.
pub const UI_TOOLS: [&str; 14] = [
    "show_chart",
    "show_choices",
    "show_commands",
    "show_files",
    "show_documents",
    "show_images",
    "show_mr",
    "show_steps",
    "task_steps",
    "show_callout",
    "show_compare",
    "show_diagram",
    "show_tests",
    "show_plan",
];

/// Trims trailing dots and ellipses (`.`, `…`) from progress labels, keeping meaningful internal punctuation.
pub fn trim_progress_label(raw: &str) -> &str {
    let mut s = raw.trim();
    while s.ends_with('.') || s.ends_with('…') {
        s = s.trim_end_matches(['.', '…']).trim();
    }
    s
}

/// Whether `name` is one of those tools (`show_chart`, `mcp__keel-ui__show_chart`).
pub fn is_ui_tool(name: &str) -> bool {
    UI_TOOLS.iter().any(|tool| {
        name == *tool || name.ends_with(&format!("__{tool}")) || name.ends_with(&format!("_{tool}"))
    })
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
