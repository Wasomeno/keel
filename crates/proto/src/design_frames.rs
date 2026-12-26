//! Wire identity and native editor RPC operations for Design Frames.
use serde::{Deserialize, Serialize};

pub const MCP_NAME: &str = "keel-design-frames";
pub const TOOLS: [&str; 6] = [
    "frame_list",
    "frame_inspect",
    "frame_create",
    "frame_edit",
    "frame_reference",
    "frame_preview",
];
pub const ARG_BYTES: usize = 256 * 1024;

/// Bound the native RPC result before base64 so it stays below the 1 MiB frame cap.
pub const PREVIEW_PNG_BYTES: usize = 600 * 1024;
pub const PREVIEW_BASE64_BYTES: usize = PREVIEW_PNG_BYTES.div_ceil(3) * 4;
pub const PREVIEW_DEFAULT_SIDE: u32 = 1024;
pub const PREVIEW_MIN_SIDE: u32 = 128;
pub const PREVIEW_MAX_SIDE: u32 = 1200;
pub const PREVIEWS_PER_RUN: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewCrop {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewArgs {
    pub frame_id: u64,
    pub crop: Option<PreviewCrop>,
    pub max_side: Option<u32>,
}

impl PreviewArgs {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.frame_id == 0 {
            return Err("Select a visible frame with a valid frame_id.");
        }
        if !(PREVIEW_MIN_SIDE..=PREVIEW_MAX_SIDE).contains(&self.side()) {
            return Err("Preview max_side must be 128–1200 pixels.");
        }
        if self.crop.is_some_and(|r| {
            ![r.x, r.y, r.width, r.height]
                .into_iter()
                .all(f32::is_finite)
                || r.x < 0.
                || r.y < 0.
                || r.width < 1.
                || r.height < 1.
        }) {
            return Err(
                "Preview crop must use nonnegative frame-local coordinates and dimensions of at least 1 px.",
            );
        }
        Ok(())
    }

    pub fn side(&self) -> u32 {
        self.max_side.unwrap_or(PREVIEW_DEFAULT_SIDE)
    }
}

pub fn is_frame_preview_tool(name: &str) -> bool {
    let name = name.strip_prefix("mcp__").unwrap_or(name);
    name.rsplit_once("__").is_some_and(|(server, tool)| {
        matches!(server, MCP_NAME | "keel_design_frames") && tool == "frame_preview"
    })
}

/// A private grant file is refreshed each turn so a warm MCP process need not
/// be restarted. Only the *contents* (not this stable handle) authorize a call.
pub fn grant_path(socket: &std::path::Path, handle: &str) -> Option<std::path::PathBuf> {
    (handle.len() == 64 && handle.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| socket.with_file_name("design-frame-grants").join(handle))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameNodeKind {
    Frame,
    Rect,
    Text,
    Image,
}

impl FrameNodeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Rect => "rect",
            Self::Text => "text",
            Self::Image => "image",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameRef {
    pub id: u64,
    pub name: String,
    pub x: f32,
    pub y: f32,
    /// Optional descendant layer ID within root frame `id`. When `None`, the
    /// reference targets the root artboard itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_kind: Option<FrameNodeKind>,
    /// Owning top-level frame name when referencing a nested layer, for breadcrumbs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    /// Originating chat's independent native board. Only the engine stamps
    /// this on a persisted UI reference; editor/tool results stay unscoped.
    /// Older references omit it and must not target a new board by layer ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_chat_id: Option<String>,
}

impl FrameRef {
    pub fn target_node_id(&self) -> u64 {
        self.layer_id.unwrap_or(self.id)
    }

    pub fn is_nested(&self) -> bool {
        self.layer_id.is_some_and(|layer_id| layer_id != self.id)
    }

    pub fn belongs_to_chat(&self, chat_id: &str) -> bool {
        !chat_id.is_empty() && self.board_chat_id.as_deref() == Some(chat_id)
    }

    pub fn valid(&self) -> bool {
        self.id > 0
            && !self.name.trim().is_empty()
            && self.name.len() <= 512
            && !self.name.chars().any(char::is_control)
            && self.x.is_finite()
            && self.y.is_finite()
            && self.layer_id.is_none_or(|layer| layer > 0)
            && self.frame_name.as_deref().is_none_or(|name| {
                !name.trim().is_empty() && name.len() <= 512 && !name.chars().any(char::is_control)
            })
            && self.width.is_none_or(|w| w.is_finite() && w > 0.)
            && self.height.is_none_or(|h| h.is_finite() && h > 0.)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameOp {
    List,
    Inspect,
    Create,
    Edit,
    Reference,
    Preview,
}

impl FrameOp {
    pub fn from_tool(name: &str) -> Option<Self> {
        match name {
            "frame_list" => Some(Self::List),
            "frame_inspect" => Some(Self::Inspect),
            "frame_create" => Some(Self::Create),
            "frame_edit" => Some(Self::Edit),
            "frame_reference" => Some(Self::Reference),
            "frame_preview" => Some(Self::Preview),
            _ => None,
        }
    }

    pub fn editor_action(self) -> &'static str {
        match self {
            Self::List => "list_frames",
            Self::Inspect | Self::Reference => "inspect_frame",
            Self::Create => "create_frame",
            Self::Edit => "edit_frame",
            Self::Preview => "preview_frame",
        }
    }

    pub fn writes_board(self) -> bool {
        matches!(self, Self::Create | Self::Edit)
    }

    pub fn allowed_in_plan(self) -> bool {
        matches!(self, Self::List | Self::Inspect | Self::Preview)
    }
}

#[cfg(test)]
mod frame_ref_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn old_tool_payloads_round_trip_without_a_board_scope() {
        let original = json!({"id":12,"name":"Pricing overview","x":-42.0,"y":65.0});
        let frame: FrameRef = serde_json::from_value(original.clone()).unwrap();
        assert!(frame.valid());
        assert_eq!(frame.board_chat_id, None);
        assert!(!frame.belongs_to_chat("new-chat"));
        assert!(!frame.belongs_to_chat(""));
        assert_eq!(serde_json::to_value(frame).unwrap(), original);
    }

    #[test]
    fn only_the_exact_board_chat_matches_a_scoped_reference() {
        let scoped = json!({"id":12,"name":"Pricing overview","x":-42.0,"y":65.0,"board_chat_id":"origin-chat"});
        let frame: FrameRef = serde_json::from_value(scoped.clone()).unwrap();
        assert!(frame.belongs_to_chat("origin-chat"));
        assert!(!frame.belongs_to_chat("other-chat"));
        assert!(!frame.belongs_to_chat("origin-chat "));
        assert_eq!(frame.target_node_id(), 12);
        assert!(!frame.is_nested());
        assert_eq!(serde_json::to_value(frame).unwrap(), scoped);
    }

    #[test]
    fn nested_layer_reference_round_trips_and_validates_fields() {
        let nested_json = json!({
            "id": 12,
            "name": "Pricing Card",
            "x": 840.0,
            "y": 96.0,
            "layer_id": 47,
            "layer_kind": "frame",
            "frame_name": "Landing Page",
            "width": 420.0,
            "height": 360.0,
            "board_chat_id": "origin-chat"
        });
        let nested: FrameRef = serde_json::from_value(nested_json.clone()).unwrap();
        assert!(nested.valid());
        assert!(nested.is_nested());
        assert_eq!(nested.target_node_id(), 47);
        assert_eq!(nested.layer_kind, Some(FrameNodeKind::Frame));
        assert_eq!(serde_json::to_value(&nested).unwrap(), nested_json);

        let mut bad = nested.clone();
        bad.layer_id = Some(0);
        assert!(!bad.valid());
        bad = nested.clone();
        bad.width = Some(0.);
        assert!(!bad.valid());
        bad = nested.clone();
        bad.frame_name = Some("Bad\nName".into());
        assert!(!bad.valid());
    }
}
