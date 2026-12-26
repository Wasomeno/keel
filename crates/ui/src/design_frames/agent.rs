//! Bounded agent access to the user's editable, native design board.
//! Mutations stage and persist a complete document before replacing live state.

use std::collections::{HashMap, HashSet};

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use super::appearance::{Stroke, TextAlignment, TextWeight};
use super::model::{Document, Id, Kind, Layout, Node, Rect, Resolved};
use super::{BoardStore, DesignEditor, Fit};

pub(crate) use keel_proto::design_frames::FrameRef as DesignFrameTag;

const PAGE_SIZE: usize = 48;
const MAX_NAME_BYTES: usize = 160;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_INSPECT_TEXT_BYTES: usize = 480;
const MAX_LAYER_SIZE: f32 = 16_384.;
const MAX_OFFSET: f32 = 1_000_000.;
const MAX_LAYER_DEPTH: usize = 12;
const MAX_OPERATION_LAYERS: usize = 256;
const MAX_BOARD_LAYERS: usize = 20_000;

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DesignAgentRequest {
    ListFrames {
        #[serde(default)]
        offset: usize,
    },
    InspectFrame {
        frame_id: Id,
        #[serde(default)]
        layer_id: Option<Id>,
        #[serde(default)]
        offset: usize,
    },
    CreateFrame(LayerSpec),
    EditFrame {
        frame_id: Id,
        #[serde(default)]
        patch: LayerSpec,
        #[serde(default)]
        edits: Vec<AgentEdit>,
        #[serde(default)]
        append: Vec<AgentAppend>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentEdit {
    layer_id: Id,
    patch: LayerSpec,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentAppend {
    parent_id: Option<Id>,
    children: Vec<LayerSpec>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AgentKind {
    Frame,
    Rect,
    Text,
}

impl From<AgentKind> for Kind {
    fn from(kind: AgentKind) -> Self {
        match kind {
            AgentKind::Frame => Self::Frame,
            AgentKind::Rect => Self::Rect,
            AgentKind::Text => Self::Text,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentStroke {
    color: String,
    width: f32,
}

/// Shared property vocabulary; only new layers accept kind and children.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LayerSpec {
    kind: Option<AgentKind>,
    name: Option<String>,
    x: Option<f32>,
    y: Option<f32>,
    width: Option<f32>,
    height: Option<f32>,
    fill: Option<String>,
    font_size: Option<f32>,
    text: Option<String>,
    text_weight: Option<TextWeight>,
    text_align: Option<TextAlignment>,
    radius: Option<f32>,
    opacity: Option<f32>,
    stroke: Option<AgentStroke>,
    clear_stroke: Option<bool>,
    clip: Option<bool>,
    layout: Option<Layout>,
    padding: Option<f32>,
    gap: Option<f32>,
    #[serde(default)]
    children: Vec<Self>,
}

struct Mutation {
    document: Document,
    response: Value,
}

pub(crate) const FRAME_CHAT_NOT_VISIBLE: &str =
    "Switch back to the originating chat in Keel before using Design Frames.";

pub(crate) fn frame_chat_visible(origin: &str, active: Option<&str>, settings_open: bool) -> bool {
    active == Some(origin) && !settings_open
}

/// The callback may resolve the active editor and touch its board. Run it only
/// if the chat that originated the request still owns that editor.
pub(crate) fn with_visible_frame_chat<T>(
    origin: &str,
    active: Option<&str>,
    settings_open: bool,
    callback: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    if !frame_chat_visible(origin, active, settings_open) {
        return Err(FRAME_CHAT_NOT_VISIBLE.into());
    }
    callback()
}

impl DesignEditor {
    pub(crate) fn run_design_agent(
        &mut self,
        request: DesignAgentRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if self.unreadable {
            return Err("The saved design board could not be loaded.".into());
        }
        let current = self.before_drag.as_ref().unwrap_or(&self.document);
        let mutation = match request {
            DesignAgentRequest::ListFrames { offset } => return Ok(list_frames(current, offset)),
            DesignAgentRequest::InspectFrame {
                frame_id,
                layer_id,
                offset,
            } => {
                return inspect_frame(current, frame_id, layer_id, offset);
            }
            mutation => mutation,
        };
        if self.drag.is_some() || self.inline_text.is_some() || self.inspector_has_pending_edits(cx)
        {
            return Err(
                "Finish the current Design Frames edit before the agent changes the board.".into(),
            );
        }
        let unchanged_baseline = self.last_persisted.as_ref().map_or_else(
            || self.document == Document::default(),
            |saved| saved == &self.document,
        );
        if !unchanged_baseline {
            return Err("Save or resolve the chat's pending board changes before the agent makes another edit.".into());
        }
        let staged = prepare_and_persist_mutation(
            &self.document,
            mutation,
            self.board_store.as_ref(),
            self.last_persisted.as_ref(),
        )?;
        if staged.document != self.document {
            self.last_persisted = Some(staged.document.clone());
            let before = std::mem::replace(&mut self.document, staged.document);
            self.history.record(before);
            self.scene = None;
            self.saved = true;
            self.error = None;
            self.refresh_inspector(window, cx);
            cx.notify();
        }
        Ok(staged.response)
    }

    /// The compact composer lists visible artboards, nested frames/components,
    /// and leaf layers that the native Frame MCP can address.
    pub(crate) fn composer_node(&self, owner: &str, target_node_id: u64) -> Option<DesignFrameTag> {
        let scope = self.composer_scope(owner)?;
        self.composer_nodes(scope)
            .into_iter()
            .find(|node| node.target_node_id() == target_node_id)
    }

    pub(crate) fn composer_nodes(&self, owner: &str) -> Vec<DesignFrameTag> {
        let Some(scope) = self.composer_scope(owner) else {
            return Vec::new();
        };
        let nodes: HashMap<_, _> = self
            .document
            .nodes
            .iter()
            .map(|node| (node.id, node))
            .collect();
        let mut current_root: Option<(Id, String, Rect)> = None;
        let mut out = Vec::new();
        for item in self.document.resolve() {
            if item.depth == 0 {
                let Some(node) = nodes.get(&item.id).copied() else {
                    current_root = None;
                    continue;
                };
                if !visible_root(node) {
                    current_root = None;
                    continue;
                }
                let root_name = frame_name(node).trim().to_owned();
                let tag = DesignFrameTag {
                    id: node.id,
                    name: root_name.clone(),
                    x: item.rect.x,
                    y: item.rect.y,
                    layer_id: None,
                    layer_kind: Some(node_kind_to_proto(node.kind)),
                    frame_name: None,
                    width: Some(item.rect.w),
                    height: Some(item.rect.h),
                    board_chat_id: Some(scope.to_owned()),
                };
                if tag.valid() {
                    out.push(tag);
                }
                current_root = Some((node.id, root_name, item.rect));
            } else if let Some((root_id, root_name, root_rect)) = &current_root
                && !item.hidden
                && let Some(node) = nodes.get(&item.id).copied()
            {
                let tag = DesignFrameTag {
                    id: *root_id,
                    name: frame_name(node).trim().to_owned(),
                    x: (item.rect.x - root_rect.x).max(0.),
                    y: (item.rect.y - root_rect.y).max(0.),
                    layer_id: Some(node.id),
                    layer_kind: Some(node_kind_to_proto(node.kind)),
                    frame_name: Some(root_name.clone()),
                    width: Some(item.rect.w),
                    height: Some(item.rect.h),
                    board_chat_id: Some(scope.to_owned()),
                };
                if tag.valid() {
                    out.push(tag);
                }
            }
        }
        out
    }

    pub(crate) fn selected_composer_nodes(&self, owner: &str) -> Vec<DesignFrameTag> {
        let Some(scope) = self.composer_scope(owner) else {
            return Vec::new();
        };
        let ids = self.selection_ids();
        if ids.is_empty() {
            return Vec::new();
        }
        let all = self.composer_nodes(scope);
        ids.into_iter()
            .filter_map(|id| all.iter().find(|n| n.target_node_id() == id).cloned())
            .collect()
    }

    pub(crate) fn composer_node_has_children(&self, target_node_id: u64) -> bool {
        self.document
            .node(target_node_id)
            .is_some_and(|n| n.kind == Kind::Frame)
            && self
                .document
                .nodes
                .iter()
                .any(|child| child.parent == Some(target_node_id) && !child.hidden)
    }

    fn composer_scope(&self, owner: &str) -> Option<&str> {
        let scope = self.board_store.as_ref()?.chat_id.as_str();
        (!self.unreadable && !scope.is_empty() && scope == owner).then_some(scope)
    }

    /// Chat references change view state only, and never open a replacement
    /// for a deleted, hidden, or otherwise unavailable positive stable ID.
    pub(crate) fn open_design_frame(
        &mut self,
        tag: &DesignFrameTag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.unreadable {
            return Err("The saved design board could not be loaded.");
        }
        if self.drag.is_some() || self.inline_text.is_some() || self.inspector_has_pending_edits(cx)
        {
            return Err("Finish the current Design Frames edit before opening another frame.");
        }
        let store = self
            .board_store
            .as_ref()
            .ok_or("This chat's Design Frames storage is unavailable.")?;
        if tag.board_chat_id.is_none() {
            return Err("This frame is from the old shared board, not this chat's board.");
        }
        let id = match_chat_frame_reference(&self.document, &store.chat_id, tag)
            .ok_or("This frame is no longer available in this chat.")?;
        // Auto-expand collapsed ancestors so nested referenced layers are visible in Layers.
        let mut cursor = self.document.node(id).and_then(|node| node.parent);
        while let Some(parent_id) = cursor {
            self.collapsed_layers.remove(&parent_id);
            cursor = self.document.node(parent_id).and_then(|node| node.parent);
        }
        self.drawer = None;
        self.select(Some(id), window, cx);
        self.fit(Fit::Layer(id), cx);
        self.focus(window, cx);
        Ok(())
    }
}

fn match_chat_frame_reference(
    document: &Document,
    chat_id: &str,
    tag: &DesignFrameTag,
) -> Option<Id> {
    if !tag.belongs_to_chat(chat_id) {
        return None;
    }
    match_frame_reference(document, tag)
}

fn match_frame_reference(document: &Document, tag: &DesignFrameTag) -> Option<Id> {
    if tag.is_nested() {
        let target = tag.target_node_id();
        let root = document.node(tag.id).filter(|node| visible_root(node))?;
        let _ = document
            .node(target)
            .filter(|_| !document.layer_hidden(target))?;
        // Confirm target actually descends from the claimed root frame.
        let mut cursor = Some(target);
        while let Some(id) = cursor {
            if id == root.id {
                return Some(target);
            }
            cursor = document.node(id).and_then(|node| node.parent);
        }
        return None;
    }
    if tag.id != 0 {
        return document
            .node(tag.id)
            .filter(|node| visible_root(node))
            .map(|node| node.id);
    }
    if !tag.x.is_finite() || !tag.y.is_finite() {
        return None;
    }
    let names: HashSet<_> = document
        .nodes
        .iter()
        .filter(|node| visible_root(node) && node.name == tag.name)
        .map(|node| node.id)
        .collect();
    if names.is_empty() {
        return None;
    }
    let mut matches = document.resolve().into_iter().filter(|item| {
        names.contains(&item.id)
            && (item.rect.x - tag.x).abs() <= 0.5
            && (item.rect.y - tag.y).abs() <= 0.5
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first.id)
}

fn visible_root(node: &Node) -> bool {
    node.kind == Kind::Frame && node.parent.is_none() && !node.hidden
}

fn root_frame(document: &Document, id: Id) -> Result<&Node, String> {
    document
        .node(id)
        .filter(|node| visible_root(node))
        .ok_or_else(|| format!("Visible top-level frame {id} was not found."))
}

fn text_preview(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn frame_name(node: &Node) -> String {
    let clean_name: String = text_preview(&node.name, MAX_NAME_BYTES)
        .chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '\u{2028}' | '\u{2029}'))
        .collect();
    if clean_name.trim().is_empty() {
        format!("Frame {}", node.id)
    } else {
        clean_name
    }
}

fn node_kind_to_proto(kind: Kind) -> keel_proto::design_frames::FrameNodeKind {
    match kind {
        Kind::Frame => keel_proto::design_frames::FrameNodeKind::Frame,
        Kind::Rect => keel_proto::design_frames::FrameNodeKind::Rect,
        Kind::Text => keel_proto::design_frames::FrameNodeKind::Text,
        Kind::Image => keel_proto::design_frames::FrameNodeKind::Image,
    }
}

#[cfg(test)]
fn scoped_composer_frame(node: &Node, scope: &str) -> Option<DesignFrameTag> {
    if !visible_root(node) {
        return None;
    }
    let tag = DesignFrameTag {
        id: node.id,
        name: frame_name(node).trim().to_owned(),
        // A top-level frame's authored origin is its canvas origin.
        x: node.rect.x,
        y: node.rect.y,
        layer_id: None,
        layer_kind: Some(node_kind_to_proto(node.kind)),
        frame_name: None,
        width: Some(node.rect.w),
        height: Some(node.rect.h),
        board_chat_id: Some(scope.to_owned()),
    };
    tag.valid().then_some(tag)
}

pub(super) fn summary(node: &Node, item: Resolved, layer_count: usize) -> Value {
    let reference = DesignFrameTag {
        id: node.id,
        name: frame_name(node),
        x: item.rect.x,
        y: item.rect.y,
        layer_id: None,
        layer_kind: None,
        frame_name: None,
        width: None,
        height: None,
        // The engine stamps the originating chat on the trusted UI part.
        board_chat_id: None,
    };
    json!({
        "frame": reference,
        "width": item.rect.w, "height": item.rect.h,
        "locked": item.locked, "layer_count": layer_count,
    })
}

fn list_frames(document: &Document, offset: usize) -> Value {
    let nodes: HashMap<_, _> = document.nodes.iter().map(|node| (node.id, node)).collect();
    let mut roots = Vec::<(Resolved, usize)>::new();
    let mut current_root = None;
    for item in document.resolve() {
        if item.depth == 0 {
            current_root = visible_root(nodes[&item.id]).then(|| {
                roots.push((item, 0));
                roots.len() - 1
            });
        } else if let Some(root) = current_root
            && !item.hidden
        {
            roots[root].1 += 1;
        }
    }
    let end = offset.saturating_add(PAGE_SIZE).min(roots.len());
    let next = (end < roots.len()).then_some(end);
    json!({
        "frames": roots.get(offset..end).unwrap_or_default().iter().map(|&(item, count)| {
            summary(nodes[&item.id], item, count)
        }).collect::<Vec<_>>(),
        "omitted": roots.len() - end, "next_offset": next,
    })
}

fn frame_items(document: &Document, id: Id) -> Result<(Resolved, Vec<Resolved>), String> {
    root_frame(document, id)?;
    let mut items = document.resolve().into_iter();
    let root = items
        .find(|item| item.id == id)
        .ok_or("Frame geometry could not be resolved.")?;
    let children = items.take_while(|item| item.depth > 0).collect();
    Ok((root, children))
}

fn inspect_frame(
    document: &Document,
    id: Id,
    layer_id: Option<Id>,
    offset: usize,
) -> Result<Value, String> {
    let (root, mut items) = frame_items(document, id)?;
    items.retain(|item| !item.hidden);
    let nodes: HashMap<_, _> = document.nodes.iter().map(|node| (node.id, node)).collect();
    let geometry: HashMap<_, _> = std::iter::once(root)
        .chain(items.iter().copied())
        .map(|item| (item.id, item.rect))
        .collect();
    if let Some(target_id) = layer_id.filter(|&target| target != id) {
        let Some(pos) = items.iter().position(|item| item.id == target_id) else {
            return Err(format!(
                "Visible layer {target_id} was not found within frame {id}."
            ));
        };
        let target = items[pos];
        let target_node = nodes[&target.id];
        let target_parent = target_node
            .parent
            .and_then(|pid| geometry.get(&pid))
            .copied()
            .unwrap_or_default();
        let descendants: Vec<_> = items[pos + 1..]
            .iter()
            .copied()
            .take_while(|item| item.depth > target.depth)
            .collect();
        let end = offset.saturating_add(PAGE_SIZE).min(descendants.len());
        let mut result = summary(nodes[&id], root, descendants.len());
        result["target"] = layer_info(target_node, target, target_parent);
        result["target_crop"] = json!({
            "x": (target.rect.x - root.rect.x).max(0.),
            "y": (target.rect.y - root.rect.y).max(0.),
            "width": target.rect.w,
            "height": target.rect.h,
        });
        result["layers"] = json!(
            descendants
                .get(offset..end)
                .unwrap_or_default()
                .iter()
                .map(|&item| {
                    let node = nodes[&item.id];
                    let parent = node
                        .parent
                        .and_then(|pid| geometry.get(&pid))
                        .copied()
                        .unwrap_or_default();
                    layer_info(node, item, parent)
                })
                .collect::<Vec<_>>()
        );
        result["omitted"] = json!(descendants.len() - end);
        result["next_offset"] = json!((end < descendants.len()).then_some(end));
        return Ok(result);
    }
    let end = offset.saturating_add(PAGE_SIZE).min(items.len());
    let mut result = summary(nodes[&id], root, items.len());
    result["properties"] = layer_info(nodes[&id], root, root.rect);
    result["layers"] = json!(
        items
            .get(offset..end)
            .unwrap_or_default()
            .iter()
            .map(|&item| {
                let node = nodes[&item.id];
                let parent = node
                    .parent
                    .and_then(|id| geometry.get(&id))
                    .copied()
                    .unwrap_or_default();
                layer_info(node, item, parent)
            })
            .collect::<Vec<_>>()
    );
    result["omitted"] = json!(items.len() - end);
    result["next_offset"] = json!((end < items.len()).then_some(end));
    Ok(result)
}

fn layer_info(node: &Node, item: Resolved, parent: Rect) -> Value {
    let mut result = json!({
        "id": node.id, "parent_id": node.parent, "kind": node.kind,
        "name": text_preview(&node.name, MAX_NAME_BYTES),
        "x": if item.depth == 0 { item.rect.x } else { item.rect.x - parent.x },
        "y": if item.depth == 0 { item.rect.y } else { item.rect.y - parent.y },
        "width": item.rect.w, "height": item.rect.h,
        "fill": format!("#{:06X}", node.fill),
        "opacity": node.appearance.opacity, "locked": item.locked,
    });
    if node.kind == Kind::Text {
        result["text"] = json!(text_preview(&node.text, MAX_INSPECT_TEXT_BYTES));
        result["text_truncated"] = json!(node.text.len() > MAX_INSPECT_TEXT_BYTES);
        result["font_size"] = json!(node.font_size);
        result["text_weight"] = json!(node.appearance.text_weight);
        result["text_align"] = json!(node.appearance.text_align);
    } else {
        result["radius"] = json!(node.appearance.radius);
        if let Some(stroke) = node.appearance.stroke {
            result["stroke"] =
                json!({"color": format!("#{:06X}", stroke.color), "width": stroke.width});
        }
    }
    if node.kind == Kind::Frame {
        result["layout"] = json!(node.layout);
        result["clip"] = json!(node.clip);
        result["padding"] = json!(node.effective_padding());
        result["gap"] = json!(node.gap);
    }
    result
}

fn prepare_and_persist_mutation(
    document: &Document,
    request: DesignAgentRequest,
    store: Option<&BoardStore>,
    expected: Option<&Document>,
) -> Result<Mutation, String> {
    let staged = prepare_mutation(document, request)?;
    if staged.document != *document {
        store
            .ok_or("This chat's Design Frames storage is unavailable.")?
            .save(&staged.document, expected)?;
    }
    Ok(staged)
}

fn prepare_mutation(document: &Document, request: DesignAgentRequest) -> Result<Mutation, String> {
    let mut staged = document.clone();
    let mut count = 0usize;
    let (root, added_ids) = match request {
        DesignAgentRequest::CreateFrame(mut root) => {
            if root.kind.is_some() || root.x.is_some() || root.y.is_some() {
                return Err(
                    "A new top-level frame is placed automatically; omit kind, x, and y.".into(),
                );
            }
            let [w, h] = dimensions(&root)?;
            let rect = frame_placement(document, w, h)?;
            let children = std::mem::take(&mut root.children);
            let id = add_one(&mut staged, None, Kind::Frame, rect, root, &mut count)?;
            (id, add_many(&mut staged, id, children, &mut count)?)
        }
        DesignAgentRequest::EditFrame {
            frame_id,
            patch,
            edits,
            append,
        } => {
            let (root, items) = frame_items(document, frame_id)?;
            if root.locked {
                return Err("Unlock the frame before editing it.".into());
            }
            if edits.len().saturating_add(append.len()) > MAX_OPERATION_LAYERS {
                return Err("Too many operations in a single design edit.".into());
            }
            let allowed: HashSet<_> = std::iter::once(root)
                .chain(items)
                .filter(|item| !item.hidden && !item.locked)
                .map(|item| item.id)
                .collect();
            patch_existing(&mut staged, frame_id, patch)?;
            let mut seen = HashSet::from([frame_id]);
            for edit in edits {
                if !allowed.contains(&edit.layer_id) || !seen.insert(edit.layer_id) {
                    return Err(format!(
                        "Layer {} is unavailable within frame {frame_id}, locked, or targeted more than once.",
                        edit.layer_id
                    ));
                }
                patch_existing(&mut staged, edit.layer_id, edit.patch)?;
            }
            let mut added_ids = Vec::new();
            for entry in append {
                let parent = entry.parent_id.unwrap_or(frame_id);
                if !allowed.contains(&parent)
                    || !staged
                        .node(parent)
                        .is_some_and(|node| node.kind == Kind::Frame)
                {
                    return Err(format!(
                        "Destination {parent} is not an editable frame within frame {frame_id}."
                    ));
                }
                added_ids.extend(add_many(&mut staged, parent, entry.children, &mut count)?);
            }
            (frame_id, added_ids)
        }
        _ => return Err("Expected a design mutation.".into()),
    };
    staged.validate()?;
    let (frame, children) = frame_items(&staged, root)?;
    let mut response = summary(
        root_frame(&staged, root)?,
        frame,
        children.iter().filter(|child| !child.hidden).count(),
    );
    response["changed"] = json!(&staged != document);
    response["added_layer_ids"] = json!(added_ids);
    Ok(Mutation {
        document: staged,
        response,
    })
}

fn dimensions(spec: &LayerSpec) -> Result<[f32; 2], String> {
    match [spec.width, spec.height] {
        [Some(w), Some(h)] if valid_size(w) && valid_size(h) => Ok([w, h]),
        _ => Err("New layers require width and height between 1 and 16,384 design units.".into()),
    }
}

fn valid_size(value: f32) -> bool {
    (1. ..=MAX_LAYER_SIZE).contains(&value)
}

fn frame_placement(document: &Document, w: f32, h: f32) -> Result<Rect, String> {
    const GUTTER: f32 = 120.;
    // Leave room even for art authored outside an unclipped frame. Keep the
    // visible board and any concealed, clipped, or temporarily hidden layer.
    let rightmost = document
        .resolve()
        .into_iter()
        .filter_map(|item| {
            item.clip
                .map_or(Some(item.rect), |clip| item.rect.intersect(clip))
        })
        .max_by(|a, b| (a.x + a.w).total_cmp(&(b.x + b.w)));
    let (x, y) = rightmost.map_or((0., 0.), |r| (r.x + r.w + GUTTER, r.y));
    if !(-MAX_OFFSET..=MAX_OFFSET).contains(&x) || !(-MAX_OFFSET..=MAX_OFFSET).contains(&y) {
        return Err("No safe position beside the existing design board was found.".into());
    }
    Ok(Rect::new(x, y, w, h))
}

fn add_many(
    doc: &mut Document,
    parent: Id,
    children: Vec<LayerSpec>,
    count: &mut usize,
) -> Result<Vec<Id>, String> {
    let mut pending: Vec<_> = children
        .into_iter()
        .rev()
        .map(|spec| (parent, spec, 1))
        .collect();
    let mut ids = Vec::new();
    while let Some((parent, mut spec, depth)) = pending.pop() {
        if depth > MAX_LAYER_DEPTH || pending.len() >= MAX_OPERATION_LAYERS {
            return Err("The new design exceeds the nesting or layer count limit.".into());
        }
        let kind = spec
            .kind
            .take()
            .map(Kind::from)
            .ok_or("Each new child requires a layer kind.")?;
        let [w, h] = dimensions(&spec)?;
        let rect = Rect::new(spec.x.unwrap_or(0.), spec.y.unwrap_or(0.), w, h);
        let children = std::mem::take(&mut spec.children);
        if kind != Kind::Frame && !children.is_empty() {
            return Err("Only a frame can contain child layers.".into());
        }
        let id = add_one(doc, Some(parent), kind, rect, spec, count)?;
        ids.push(id);
        pending.extend(children.into_iter().rev().map(|spec| (id, spec, depth + 1)));
    }
    Ok(ids)
}

fn add_one(
    doc: &mut Document,
    parent: Option<Id>,
    kind: Kind,
    rect: Rect,
    spec: LayerSpec,
    count: &mut usize,
) -> Result<Id, String> {
    if *count >= MAX_OPERATION_LAYERS
        || doc.nodes.len() >= MAX_BOARD_LAYERS
        || !doc.can_allocate_layer()
    {
        return Err("This design operation exceeds the layer capacity.".into());
    }
    let id = doc.add(kind, parent, rect);
    let node = doc
        .node_mut(id)
        .ok_or("Could not allocate the design layer.")?;
    if spec.name.is_none() && parent.is_none() {
        return Err("Give the new frame a name.".into());
    }
    validate_fields(kind, &spec)?;
    apply_fields(node, spec)?;
    *count += 1;
    Ok(id)
}

fn patch_existing(doc: &mut Document, id: Id, spec: LayerSpec) -> Result<(), String> {
    if spec.kind.is_some() || !spec.children.is_empty() {
        return Err(
            "Patches cannot change a layer kind or replace children. Use append for new layers."
                .into(),
        );
    }
    let node = doc.node(id).ok_or("Design layer was not found.")?;
    validate_fields(node.kind, &spec)?;
    let parent_id = node.parent;
    let geometry_changed = [spec.x, spec.y, spec.width, spec.height]
        .iter()
        .any(Option::is_some);
    if geometry_changed
        && (spec.x.is_some() || spec.y.is_some())
        && parent_id
            .and_then(|id| doc.node(id))
            .is_some_and(|parent| parent.layout != Layout::Free)
    {
        return Err("A layer inside auto layout has no editable x/y; change its containing frame layout instead.".into());
    }
    if let Some(layout) = spec.layout {
        doc.set_layout(id, layout);
    }
    if geometry_changed {
        let items = doc.resolve();
        let old = items
            .iter()
            .find(|item| item.id == id)
            .ok_or("Design layer geometry was not found.")?
            .rect;
        let parent = parent_id
            .and_then(|id| items.iter().find(|item| item.id == id))
            .map(|item| item.rect)
            .unwrap_or_default();
        let next = Rect::new(
            spec.x.map_or(old.x, |x| parent.x + x),
            spec.y.map_or(old.y, |y| parent.y + y),
            spec.width.unwrap_or(old.w),
            spec.height.unwrap_or(old.h),
        );
        if next != old && !doc.set_world_rect(id, next) {
            return Err("The new layer geometry is outside the editable bounds.".into());
        }
    }
    apply_fields(doc.node_mut(id).ok_or("Design layer was not found.")?, spec)
}

fn validate_fields(kind: Kind, spec: &LayerSpec) -> Result<(), String> {
    if spec.name.as_ref().is_some_and(|name| {
        name.trim().is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control)
    }) {
        return Err("Layer names must contain 1 to 160 bytes and no control characters.".into());
    }
    if [spec.x, spec.y]
        .into_iter()
        .flatten()
        .any(|v| !(-MAX_OFFSET..=MAX_OFFSET).contains(&v))
        || [spec.width, spec.height]
            .into_iter()
            .flatten()
            .any(|v| !valid_size(v))
    {
        return Err("Layer position or size is outside the editable bounds.".into());
    }
    if spec.text.as_ref().is_some_and(|v| {
        v.len() > MAX_TEXT_BYTES
            || v.chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    }) {
        return Err(
            "Layer text exceeds 4,096 bytes or contains unsupported control characters.".into(),
        );
    }
    if kind != Kind::Text
        && (spec.text.is_some()
            || spec.font_size.is_some()
            || spec.text_weight.is_some()
            || spec.text_align.is_some())
    {
        return Err("Only text layers accept text and typography properties.".into());
    }
    if kind == Kind::Text
        && (spec.radius.is_some() || spec.stroke.is_some() || spec.clear_stroke == Some(true))
    {
        return Err("Text layers do not support frame corner or border styles.".into());
    }
    if kind != Kind::Frame
        && (spec.layout.is_some()
            || spec.clip.is_some()
            || spec.padding.is_some()
            || spec.gap.is_some())
    {
        return Err("Layout, padding, gap, and clipping only apply to frame layers.".into());
    }
    if spec.font_size.is_some_and(|v| !(1. ..=512.).contains(&v))
        || spec.opacity.is_some_and(|v| !(0. ..=1.).contains(&v))
        || [spec.radius, spec.padding, spec.gap]
            .into_iter()
            .flatten()
            .any(|v| !(0. ..=MAX_LAYER_SIZE).contains(&v))
    {
        return Err("Typography, spacing, or opacity is outside the editable bounds.".into());
    }
    if spec.stroke.is_some() && spec.clear_stroke == Some(true) {
        return Err("Set a stroke or clear it, not both.".into());
    }
    Ok(())
}

fn color(value: &str) -> Result<u32, String> {
    value
        .strip_prefix('#')
        .filter(|value| value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        .ok_or_else(|| "Colors must use #RRGGBB format.".into())
}

fn apply_fields(node: &mut Node, spec: LayerSpec) -> Result<(), String> {
    if let Some(name) = spec.name {
        node.name = name.trim().into();
    }
    if let Some(fill) = spec.fill {
        node.fill = color(&fill)?;
    }
    if let Some(text) = spec.text {
        node.text = text;
    }
    if let Some(size) = spec.font_size {
        node.font_size = size;
    }
    if let Some(weight) = spec.text_weight {
        node.appearance.text_weight = weight;
    }
    if let Some(align) = spec.text_align {
        node.appearance.text_align = align;
    }
    if let Some(radius) = spec.radius {
        node.appearance.radius = radius;
    }
    if let Some(opacity) = spec.opacity {
        node.appearance.opacity = opacity;
    }
    if spec.clear_stroke == Some(true) {
        node.appearance.stroke = None;
    }
    if let Some(stroke) = spec.stroke {
        if !(0.01..=MAX_LAYER_SIZE).contains(&stroke.width) {
            return Err("Stroke width must be greater than 0 and no more than 16,384.".into());
        }
        node.appearance.stroke = Some(Stroke {
            color: color(&stroke.color)?,
            width: stroke.width,
        });
    }
    if let Some(clip) = spec.clip {
        node.clip = clip;
    }
    if let Some(layout) = spec.layout {
        node.layout = layout;
    }
    if let Some(padding) = spec.padding {
        node.padding = padding;
        node.padding_sides = None;
    }
    if let Some(gap) = spec.gap {
        node.gap = gap;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::model::History;
    use super::*;

    fn request(value: Value) -> DesignAgentRequest {
        serde_json::from_value(value).unwrap()
    }

    fn create_page(document: &Document) -> Mutation {
        prepare_mutation(document, request(json!({
            "action": "create_frame",
            "name": "Northwind landing page",
            "width": 1440, "height": 1200, "fill": "#F9F8F2",
            "children": [
                { "kind": "frame", "name": "Hero", "x": 80, "y": 140,
                  "width": 1280, "height": 600, "fill": "#E8ECF7",
                  "layout": "vertical", "padding": 42, "gap": 20, "radius": 24,
                  "children": [
                      { "kind": "text", "name": "Headline", "width": 1000, "height": 84,
                        "text": "A quieter kind of travel", "fill": "#10132A", "font_size": 56,
                        "text_weight": "bold" },
                      { "kind": "rect", "name": "CTA", "width": 180, "height": 48,
                        "fill": "#7186FF", "radius": 24, "stroke": { "color": "#152042", "width": 1 } }
                  ] },
                { "kind": "text", "name": "Footer", "x": 80, "y": 1050,
                  "width": 560, "height": 40, "text": "Northwind" }
            ]
        }))).unwrap()
    }

    #[test]
    fn native_page_creation_is_editable_and_undoable_as_one_transaction() {
        let original = Document::sample();
        let original_nodes = original.nodes.clone();
        let Mutation {
            mut document,
            response,
        } = create_page(&original);
        assert_eq!(response["layer_count"], 4);
        assert!(response["added_layer_ids"].is_array());
        assert_eq!(response["frame"]["x"], 2050.);
        assert_eq!(document.nodes[..original_nodes.len()], original_nodes);
        let tag: DesignFrameTag = serde_json::from_value(response["frame"].clone()).unwrap();
        let page = inspect_frame(&document, tag.id, None, 0).unwrap();
        assert_eq!(page["layers"][0]["name"], "Hero");
        assert_eq!(page["layers"][1]["text"], "A quieter kind of travel");
        assert_eq!(page["layers"][1]["text_weight"], "bold");
        assert_eq!(page["layers"][2]["stroke"]["color"], "#152042");
        assert_eq!(page["layers"][2]["y"], 146.);
        let persisted = Document::from_json(&document.to_json().unwrap()).unwrap();
        assert_eq!(document, persisted);
        let mut history = History::default();
        history.record(original);
        assert!(history.undo(&mut document));
        assert_eq!(document.nodes, original_nodes);
        assert!(!history.can_undo());
        assert!(history.redo(&mut document));
        assert_eq!(document, persisted);
    }

    #[test]
    fn invalid_nested_and_cross_frame_edits_leave_everything_unchanged() {
        let original = Document::sample();
        let snapshot = original.to_json().unwrap();
        let bad = request(json!({
            "action": "create_frame", "name": "Invalid", "width": 1024, "height": 768,
            "children": [
                {"kind": "text", "width": 90, "height": 40, "text": "Not committed"},
                {"kind": "rect", "width": 60, "height": 50, "fill": "#ggabcd"}
            ]
        }));
        assert!(prepare_mutation(&original, bad).is_err());
        let roots: Vec<_> = original
            .nodes
            .iter()
            .filter(|n| n.parent.is_none())
            .collect();
        let unrelated = original
            .nodes
            .iter()
            .find(|n| n.parent == Some(roots[1].id))
            .unwrap()
            .id;
        let bad = request(json!({
            "action": "edit_frame", "frame_id": roots[0].id, "patch": {"name": "Not committed"},
            "edits": [{"layer_id": unrelated, "patch": {"width": 50}}]
        }));
        assert!(prepare_mutation(&original, bad).is_err());
        assert_eq!(original.to_json().unwrap(), snapshot);
    }

    #[test]
    fn edit_appends_and_updates_only_explicit_unlocked_targets() {
        let original = create_page(&Document::sample()).document;
        let root = original
            .nodes
            .iter()
            .find(|n| n.name == "Northwind landing page")
            .unwrap()
            .id;
        let hero = original.nodes.iter().find(|n| n.name == "Hero").unwrap().id;
        let cta = original.nodes.iter().find(|n| n.name == "CTA").unwrap().id;
        let footer = original
            .nodes
            .iter()
            .find(|n| n.name == "Footer")
            .unwrap()
            .id;
        let change = json!({"action": "edit_frame", "frame_id": root,
            "patch": {"name": "Northwind / v2", "height": 1500},
            "edits": [{"layer_id": cta, "patch": {"clear_stroke": true, "fill": "#FF0011"}}],
            "append": [{"parent_id": hero, "children": [
                {"kind": "text", "name": "Fine print", "width": 280, "height": 40, "text": "Made for the road"}
            ]}]
        });
        let updated = prepare_mutation(&original, request(change.clone()))
            .unwrap()
            .document;
        assert_eq!(updated.node(root).unwrap().rect.h, 1500.);
        assert!(updated.node(cta).unwrap().appearance.stroke.is_none());
        assert_eq!(updated.node(footer), original.node(footer));
        assert_eq!(updated.nodes.last().unwrap().parent, Some(hero));
        assert_eq!(updated.nodes.last().unwrap().text, "Made for the road");
        let mut locked = original;
        locked.node_mut(hero).unwrap().locked = true;
        assert!(prepare_mutation(&locked, request(change)).is_err());
    }

    #[test]
    fn stale_positive_id_is_not_retargeted_and_legacy_location_must_be_unique() {
        let mut doc = Document::default();
        let id = doc.add(Kind::Frame, None, Rect::new(20., 30., 800., 600.));
        doc.node_mut(id).unwrap().name = "Homepage".into();
        let tag = DesignFrameTag {
            id,
            name: "Homepage".into(),
            x: 20.,
            y: 30.,
            layer_id: None,
            layer_kind: None,
            frame_name: None,
            width: None,
            height: None,
            board_chat_id: Some("first".into()),
        };
        assert_eq!(match_frame_reference(&doc, &tag), Some(id));
        doc.node_mut(id).unwrap().name = "Renamed".into();
        doc.node_mut(id).unwrap().rect.x = 400.;
        assert_eq!(match_frame_reference(&doc, &tag), Some(id));
        doc.node_mut(id).unwrap().hidden = true;
        assert_eq!(match_frame_reference(&doc, &tag), None);
        doc.remove(id);
        let replacement = doc.add(Kind::Frame, None, Rect::new(20., 30., 800., 600.));
        doc.node_mut(replacement).unwrap().name = "Homepage".into();
        assert_eq!(match_frame_reference(&doc, &tag), None);
        let legacy = DesignFrameTag { id: 0, ..tag };
        assert_eq!(match_frame_reference(&doc, &legacy), Some(replacement));
        doc.duplicate(replacement);
        let other = doc.nodes.last_mut().unwrap();
        other.name = "Homepage".into();
        other.rect.x = 20.;
        other.rect.y = 30.;
        assert_eq!(match_frame_reference(&doc, &legacy), None);
    }

    #[test]
    fn allocator_does_not_reuse_a_persisted_chat_reference_after_undo() {
        let before = Document::default();
        let Mutation {
            mut document,
            response,
        } = create_page(&before);
        let old: DesignFrameTag = serde_json::from_value(response["frame"].clone()).unwrap();
        let mut history = History::default();
        history.record(before);
        assert!(history.undo(&mut document));
        assert!(document.nodes.is_empty());
        // Undo state is saved; opening a fresh editor must retain the watermark.
        let reopened = Document::from_json(&document.to_json().unwrap()).unwrap();
        let Mutation {
            document: replacement,
            response,
        } = create_page(&reopened);
        let new: DesignFrameTag = serde_json::from_value(response["frame"].clone()).unwrap();
        assert!(new.id > old.id);
        assert_eq!(match_frame_reference(&replacement, &old), None);
    }

    #[test]
    fn inspection_is_paged_and_hidden_text_is_never_returned() {
        let mut document = Document::default();
        let root = document.add(Kind::Frame, None, Rect::new(0., 0., 100., 100.));
        let hidden = document.add(Kind::Frame, Some(root), Rect::new(0., 0., 100., 100.));
        document.node_mut(hidden).unwrap().hidden = true;
        let secret = document.add(Kind::Text, Some(hidden), Rect::new(0., 0., 70., 20.));
        document.node_mut(secret).unwrap().text = "never returned".into();
        for _ in 0..PAGE_SIZE + 3 {
            let id = document.add(Kind::Text, Some(root), Rect::new(0., 0., 70., 20.));
            document.node_mut(id).unwrap().text = "🙂".repeat(MAX_INSPECT_TEXT_BYTES);
        }
        let first = inspect_frame(&document, root, None, 0).unwrap();
        assert_eq!(first["layer_count"], PAGE_SIZE + 3);
        assert_eq!(first["layers"].as_array().unwrap().len(), PAGE_SIZE);
        assert_eq!(first["next_offset"], PAGE_SIZE);
        assert_eq!(first["omitted"], 3);
        assert_eq!(first["layers"][0]["text_truncated"], true);
        assert!(!first.to_string().contains("never returned"));
        assert_eq!(
            list_frames(&document, 0)["frames"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let last = inspect_frame(&document, root, None, PAGE_SIZE).unwrap();
        assert_eq!(last["layers"].as_array().unwrap().len(), 3);
        assert!(last["next_offset"].is_null());
    }

    #[test]
    fn chat_reference_cannot_open_a_different_board_with_the_same_layer_id() {
        let first = create_page(&Document::default());
        let other = create_page(&Document::default());
        let mut frame: DesignFrameTag =
            serde_json::from_value(first.response["frame"].clone()).unwrap();
        assert_eq!(first.response["frame"], other.response["frame"]);
        // A provider result and an old shared-board tag have no trusted scope.
        assert_eq!(
            match_chat_frame_reference(&first.document, "first", &frame),
            None
        );
        frame.board_chat_id = Some("first".into());
        assert_eq!(
            match_chat_frame_reference(&first.document, "first", &frame),
            Some(frame.id)
        );
        assert_eq!(
            match_chat_frame_reference(&other.document, "other", &frame),
            None
        );
        frame.id = 0;
        assert!(match_chat_frame_reference(&first.document, "first", &frame).is_some());
        assert!(match_chat_frame_reference(&other.document, "other", &frame).is_none());
    }

    #[tokio::test]
    async fn pending_design_edit_after_chat_switch_cannot_touch_either_board() {
        use std::{cell::Cell, fs, path::PathBuf};
        use tokio::sync::oneshot;

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(
            std::env::temp_dir().join(format!("keel-frame-switch-{}", uuid::Uuid::new_v4())),
        );
        fs::create_dir(&scratch.0).unwrap();

        let first_id = "fixture-first";
        let second_id = "fixture-second";
        let first = BoardStore::for_chat(&scratch.0, first_id).unwrap();
        let second = BoardStore::for_chat(&scratch.0, second_id).unwrap();
        let original = create_page(&Document::default());
        let frame_id = original.response["frame"]["id"].as_u64().unwrap();

        // Both boards have exactly the same stable ID, label and geometry. An
        // edit sent to the wrong visible board would still be valid there.
        for board in [&first, &second] {
            board.save(&original.document, None).unwrap();
            assert_eq!(
                inspect_frame(&board.load().unwrap().unwrap(), frame_id, None, 0).unwrap()["frame"],
                original.response["frame"]
            );
        }
        let first_path = first.folder.join(super::super::DOC_FILE);
        let second_path = second.folder.join(super::super::DOC_FILE);
        let initial_bytes = fs::read(&first_path).unwrap();
        assert_eq!(fs::read(&second_path).unwrap(), initial_bytes);

        let active = Cell::new(Some(first_id));
        let callbacks = Cell::new(0);
        let apply = |origin, name| {
            let visible = active.get();
            with_visible_frame_chat(origin, visible, false, || {
                callbacks.set(callbacks.get() + 1);
                // Like the real callback, resolve the editor only after the
                // visibility gate. The selected board cannot be chosen by ID/name.
                let board = if visible == Some(first_id) {
                    &first
                } else {
                    &second
                };
                let expected = board.load()?.unwrap();
                prepare_and_persist_mutation(
                    &expected,
                    request(json!({
                        "action": "edit_frame", "frame_id": frame_id, "patch": {"name": name}
                    })),
                    Some(board),
                    Some(&expected),
                )
            })
        };

        // This fixture stages the post-claim boundary, not the GPUI window,
        // approval UI or authenticated lease. Two barriers, no timing guesses.
        let (pending_tx, pending_rx) = oneshot::channel();
        let (claim_tx, claim_rx) = oneshot::channel();
        let pending_edit = async {
            assert!(frame_chat_visible(first_id, active.get(), false));
            pending_tx.send(()).unwrap();
            claim_rx.await.unwrap();
            apply(first_id, "First approved rename")
        };
        let switch = async {
            pending_rx.await.unwrap();
            active.set(Some(second_id));
            claim_tx.send(()).unwrap();
        };
        let (blocked, ()) = tokio::join!(pending_edit, switch);
        assert!(matches!(blocked, Err(ref error) if error == FRAME_CHAT_NOT_VISIBLE));
        assert_eq!(
            callbacks.get(),
            0,
            "no editor or board access after switching"
        );
        assert_eq!(fs::read(&first_path).unwrap(), initial_bytes);
        assert_eq!(fs::read(&second_path).unwrap(), initial_bytes);

        // Fresh requests under the correct active chat can still edit. This
        // proves both paths can mutate and rejects a vacuous always-deny gate.
        apply(second_id, "Second rename").unwrap();
        assert_eq!(
            second.load().unwrap().unwrap().node(frame_id).unwrap().name,
            "Second rename"
        );
        assert_eq!(fs::read(&first_path).unwrap(), initial_bytes);
        let second_updated = fs::read(&second_path).unwrap();
        active.set(Some(first_id));
        apply(first_id, "First approved rename").unwrap();
        assert_eq!(
            first.load().unwrap().unwrap().node(frame_id).unwrap().name,
            "First approved rename"
        );
        assert_eq!(fs::read(&second_path).unwrap(), second_updated);
        assert_eq!(callbacks.get(), 2);
    }

    #[test]
    fn composer_references_use_only_visible_root_artboards_and_keep_duplicate_names_distinct() {
        let mut doc = Document::default();
        let rect = Rect::new(10., 20., 320., 600.);
        let first = doc.add(Kind::Frame, None, rect);
        let other = doc.add(Kind::Frame, None, rect);
        let hidden = doc.add(Kind::Frame, None, rect);
        let child = doc.add(Kind::Frame, Some(first), rect);
        let shape = doc.add(Kind::Rect, None, rect);
        for id in [first, other] {
            doc.node_mut(id).unwrap().name = "  Book\u{2028} cover  ".into();
        }
        doc.node_mut(hidden).unwrap().hidden = true;
        for id in [hidden, child, shape] {
            assert!(scoped_composer_frame(doc.node(id).unwrap(), "chat-a").is_none());
        }
        let first = scoped_composer_frame(doc.node(first).unwrap(), "chat-a").unwrap();
        let other = scoped_composer_frame(doc.node(other).unwrap(), "chat-a").unwrap();
        assert_eq!(first.name, "Book cover");
        assert_eq!(first.name, other.name);
        assert_ne!(first.id, other.id);
        assert_eq!((first.x, first.y), (10., 20.));
        assert!(first.belongs_to_chat("chat-a"));
        assert!(!first.belongs_to_chat("chat-b"));
    }

    #[test]
    fn legacy_frame_names_still_produce_valid_display_references() {
        let mut doc = Document::default();
        let id = doc.add(Kind::Frame, None, Rect::new(20., 30., 800., 600.));
        doc.node_mut(id).unwrap().name = "\n\t ".into();
        let result = inspect_frame(&doc, id, None, 0).unwrap();
        let tag: DesignFrameTag = serde_json::from_value(result["frame"].clone()).unwrap();
        assert!(tag.valid());
        assert_eq!(tag.name, format!("Frame {id}"));
        assert_eq!(match_frame_reference(&doc, &tag), Some(id));
    }

    #[test]
    fn inspect_frame_with_layer_id_targets_component_subtree_and_crop() {
        let doc = create_page(&Document::sample()).document;
        let root = doc
            .nodes
            .iter()
            .find(|n| n.name == "Northwind landing page")
            .unwrap()
            .id;
        let hero = doc.nodes.iter().find(|n| n.name == "Hero").unwrap().id;
        let cta = doc.nodes.iter().find(|n| n.name == "CTA").unwrap().id;
        let result = inspect_frame(&doc, root, Some(hero), 0).unwrap();
        assert_eq!(result["target"]["id"], hero);
        assert!(result["target_crop"]["width"].as_f64().unwrap() > 0.);
        let ids: Vec<u64> = result["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["id"].as_u64().unwrap())
            .collect();
        assert!(ids.contains(&cta));
        assert!(!ids.contains(&hero));
        assert!(inspect_frame(&doc, root, Some(999_999), 0).is_err());

        let nested_tag = DesignFrameTag {
            id: root,
            name: "Hero".into(),
            x: 0.,
            y: 0.,
            layer_id: Some(hero),
            layer_kind: Some(keel_proto::design_frames::FrameNodeKind::Frame),
            frame_name: Some("Northwind landing page".into()),
            width: Some(100.),
            height: Some(100.),
            board_chat_id: Some("chat-a".into()),
        };
        assert_eq!(match_frame_reference(&doc, &nested_tag), Some(hero));
    }

    #[test]
    fn parser_rejects_unknown_fields_and_executable_or_external_layer_kinds() {
        for invalid in [
            json!({"action":"create_frame","name":"Nope","width":100,"height":100,"html":"text"}),
            json!({"action":"create_frame","name":"Nope","width":100,"height":100,"children":[{"kind":"image","path":"/etc/passwd","width":30,"height":30}]}),
            json!({"action":"edit_frame","frame_id":1,"delete":[2]}),
            json!({"action":"inspect_frame","frame_id":1,"path":"board.json"}),
        ] {
            assert!(serde_json::from_value::<DesignAgentRequest>(invalid).is_err());
        }
    }
}
