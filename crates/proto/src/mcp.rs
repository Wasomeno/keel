//! Stable built-in MCP identities and the shared user-server naming contract.

pub mod composition;
pub mod decision_brief;

pub use crate::design_frames::MCP_NAME as DESIGN_FRAMES_MCP_NAME;

/// Internal chat cards. Not a user-managed server in the Installed catalog.
pub const UI_MCP_NAME: &str = "keel-ui";
pub const BROWSER_MCP_NAME: &str = "keel-browser";
pub const DESIGN_BANK_MCP_NAME: &str = "keel-design-bank";
pub const MODELING_MCP_NAME: &str = crate::modeling::MCP_NAME;

/// Reserved tool namespaces, in the existing built-in presentation order.
pub const BUILTIN_MCP_IDS: [&str; 5] = [
    UI_MCP_NAME,
    BROWSER_MCP_NAME,
    DESIGN_BANK_MCP_NAME,
    DESIGN_FRAMES_MCP_NAME,
    MODELING_MCP_NAME,
];

/// All supported snapshot modes, including computed styles from the live tab.
pub const BROWSER_SNAPSHOT_MODES: [&str; 3] = ["interactive", "text", "design"];

/// Tools advertised by Keel's built-in browser.
pub const BROWSER_TOOLS: [&str; 13] = [
    "browser_open_pane",
    "browser_navigate",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_select_option",
    "browser_press_key",
    "browser_scroll",
    "browser_wait_for",
    "browser_handle_dialog",
    "browser_upload",
    "browser_console",
    "browser_screenshot",
];

/// Tools advertised by the built-in Design Bank MCP.
pub const DESIGN_BANK_TOOLS: [&str; 4] = [
    "design_search",
    "design_view",
    "design_inspect",
    "design_save",
];

/// Tools the `keel-ui` MCP server advertises. A harness may prefix the name.
pub const UI_TOOLS: [&str; 21] = [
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
    "show_model",
    "show_video",
    "show_statistics",
    "show_table",
    "show_dashboard",
    "show_composition",
    "show_decision_brief",
];

/// Resolve the exact built-in UI namespace, including historical tool-name
/// encodings. Never strip arbitrary prefixes or match an arbitrary suffix.
fn ui_tool_base(name: &str) -> &str {
    let qualified = name
        .strip_prefix("mcp__")
        .or_else(|| name.strip_prefix("mcp_"))
        .unwrap_or(name);
    for namespace in [UI_MCP_NAME, "keel_ui"] {
        if let Some(rest) = qualified.strip_prefix(namespace)
            && let Some(tool) = rest.strip_prefix("__").or_else(|| rest.strip_prefix('_'))
        {
            return tool;
        }
    }
    // Bare names are the stdio MCP's own RPC entry point and pre-namespace
    // trace spelling. A prefix without a known namespace is not a bare name.
    name
}

/// The canonical name of an advertised native card tool.
pub fn ui_tool_name(name: &str) -> Option<&'static str> {
    let tool = ui_tool_base(name);
    UI_TOOLS.into_iter().find(|candidate| *candidate == tool)
}

/// Historically stored stats rows are hidden in chat, but not callable.
pub fn is_retired_ui_tool(name: &str) -> bool {
    ui_tool_base(name) == "show_stats"
}

/// An assigned ID can include a suffix to disambiguate a generated slug.
/// Keep the existing save/load limit (24 slug characters plus suffix room).
pub const MCP_SERVER_ID_MAX: usize = 28;
pub const MCP_SERVER_NAME_MAX: usize = 40;

/// User server namespace syntax, shared by stored servers and Discover.
pub fn valid_user_mcp_server_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MCP_SERVER_ID_MAX
        && !id.starts_with('-')
        && !id.ends_with('-')
        && !id.contains("--")
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !BUILTIN_MCP_IDS.contains(&id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_tool_names_preserve_native_and_legacy_spellings() {
        for tool in UI_TOOLS {
            for prefix in [
                "",
                "keel-ui__",
                "keel_ui__",
                "mcp__keel-ui__",
                "mcp__keel_ui__",
                "keel-ui_",
                "keel_ui_",
                "mcp__keel-ui_",
                "mcp_keel_ui_",
            ] {
                let raw = format!("{prefix}{tool}");
                assert_eq!(ui_tool_name(&raw), Some(tool), "{raw}");
            }
        }
    }

    #[test]
    fn ui_tool_names_reject_unrelated_and_nested_namespaces() {
        for raw in [
            "other__show_choices",
            "other_show_choices",
            "other__keel-ui__show_choices",
            "mcp__other__show_choices",
            "mcp__show_choices",
            "keel-ui-other__show_choices",
            "keel-ui__show_choices_more",
            "keel-ui__other__show_choices",
        ] {
            assert_eq!(ui_tool_name(raw), None, "{raw}");
        }
        assert_eq!(ui_tool_name("show_stats"), None);
        assert!(is_retired_ui_tool("mcp__keel-ui__show_stats"));
        assert!(is_retired_ui_tool("keel-ui__show_stats"));
        assert!(is_retired_ui_tool("show_stats"));
        assert!(!is_retired_ui_tool("other__keel-ui__show_stats"));
    }

    #[test]
    fn user_server_namespaces_cannot_take_a_builtin_or_use_invalid_spelling() {
        for id in BUILTIN_MCP_IDS
            .into_iter()
            .chain(["", "Upper", "-a", "a-", "a--b", "a_b"])
        {
            assert!(!valid_user_mcp_server_id(id), "{id:?}");
        }
        assert!(valid_user_mcp_server_id("keel-browser-2"));
        assert!(valid_user_mcp_server_id(&"a".repeat(MCP_SERVER_ID_MAX)));
        assert!(!valid_user_mcp_server_id(
            &"a".repeat(MCP_SERVER_ID_MAX + 1)
        ));
    }
}
