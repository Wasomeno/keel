//! Native Design Frame and component references in the composer.
//! Labels are user-facing. Only scoped editor tokens become numeric references
//! at send time: raw/pasted @ names do not authorize a board lookup.
use std::ops::Range;

use gpui::{AnyElement, Context, Pixels, Window, div, prelude::*};
use gpui_base::input::{InlineToken, InputContent, TextareaState};
use keel_proto::design_frames::{FrameNodeKind, FrameRef};
use keel_theme::Tokens;

use super::mention_inline::plan_bot_mention;
use crate::icons::Icon;
use crate::style::{KeelStyled, c, zpx};

const TOKEN_PREFIX: &str = "design-frame:";
const MAX_FRAMES: usize = 8;
pub(super) const STALE: &str =
    "A tagged frame or layer is no longer available in this chat. Remove its tag to send.";
pub(super) const NEW_CHAT: &str = "Frame tags belong to this chat. Use this chat’s provider or remove the tags before starting a new chat.";

pub(super) fn query(
    text: &str,
    cursor: usize,
    tokens: impl IntoIterator<Item = Range<usize>>,
) -> Option<(usize, &str)> {
    let before = text.get(..cursor)?;
    let at = before.rfind('@')?;
    if before[..at]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '@'))
        || tokens
            .into_iter()
            .any(|range| range.start < cursor && range.end > at)
    {
        return None;
    }
    let suffix = &before[at + 1..];
    (suffix.len() <= 512
        && !suffix
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')))
    .then_some((at, suffix))
}

pub(super) fn rank_nodes(
    nodes: impl IntoIterator<Item = FrameRef>,
    selected_ids: &[u64],
    query: &str,
) -> Vec<FrameRef> {
    let raw_query = query.trim();
    let lower = raw_query.to_lowercase();
    let drill = raw_query.split_once('/').map(|(parent, child)| {
        (parent.trim().to_lowercase(), child.trim().to_lowercase())
    });
    let mut ranked = Vec::<(u8, FrameRef)>::new();
    for node in nodes {
        let name = node.name.to_lowercase();
        let target_id = node.target_node_id();
        let is_selected = selected_ids.contains(&target_id);
        let is_root = !node.is_nested();
        let is_frame = matches!(node.layer_kind, None | Some(FrameNodeKind::Frame));
        let frame_name = node.frame_name.as_deref().unwrap_or("").to_lowercase();
        let score = if let Some((parent_q, child_q)) = &drill {
            if !node.is_nested() || (!parent_q.is_empty() && frame_name != *parent_q) {
                continue;
            }
            if child_q.is_empty() {
                if is_frame { 0 } else { 1 }
            } else if let Some(id_q) = child_q.strip_prefix('#') {
                if !target_id.to_string().starts_with(id_q) {
                    continue;
                }
                0
            } else if name == *child_q {
                0
            } else if name.starts_with(child_q.as_str()) {
                1
            } else if name.contains(child_q.as_str()) {
                2
            } else {
                continue;
            }
        } else if lower.is_empty() {
            if is_selected {
                0
            } else if is_root {
                1
            } else if is_frame {
                2
            } else {
                3
            }
        } else if let Some(id_q) = lower.strip_prefix('#') {
            if !target_id.to_string().starts_with(id_q) {
                continue;
            }
            0
        } else if name == lower {
            if is_root { 0 } else if is_frame { 1 } else { 2 }
        } else if name.starts_with(lower.as_str()) {
            if is_root { 1 } else if is_frame { 2 } else { 3 }
        } else if name.contains(lower.as_str()) {
            if is_root { 2 } else if is_frame { 3 } else { 4 }
        } else if !frame_name.is_empty() && frame_name.contains(lower.as_str()) {
            5
        } else {
            continue;
        };
        let index = ranked.partition_point(|(other, _)| *other <= score);
        if index < MAX_FRAMES {
            ranked.insert(index, (score, node));
            ranked.truncate(MAX_FRAMES);
        }
    }
    ranked.into_iter().map(|(_, node)| node).collect()
}

pub(super) fn node_icon(frame: &FrameRef) -> Icon {
    match frame.layer_kind {
        Some(FrameNodeKind::Frame) if frame.is_nested() => Icon::ProjectLayers,
        Some(FrameNodeKind::Rect) => Icon::Rectangle,
        Some(FrameNodeKind::Text) => Icon::FileText,
        Some(FrameNodeKind::Image) => Icon::Image,
        _ => Icon::LayoutTemplate,
    }
}

fn id_for(chat: &str, frame_id: u64, node_id: u64) -> String {
    // Length-prefixed chat scope allows every valid chat-id delimiter.
    if node_id == frame_id {
        format!("{TOKEN_PREFIX}{}:{chat}:{frame_id}", chat.len())
    } else {
        format!("{TOKEN_PREFIX}{}:{chat}:{frame_id}:{node_id}", chat.len())
    }
}

/// Returns `(frame_id, node_id)` if `token` belongs to `chat`.
pub(super) fn scoped_ids(token: &str, chat: &str) -> Option<(u64, u64)> {
    let (length, rest) = token.strip_prefix(TOKEN_PREFIX)?.split_once(':')?;
    if chat.is_empty() || length.parse::<usize>().ok()? != chat.len() {
        return None;
    }
    let tail = rest.strip_prefix(chat)?.strip_prefix(':')?;
    if let Some((frame_s, node_s)) = tail.split_once(':') {
        let frame_id: u64 = frame_s.parse().ok()?;
        let node_id: u64 = node_s.parse().ok()?;
        (frame_id != 0 && node_id != 0).then_some((frame_id, node_id))
    } else {
        let id: u64 = tail.parse().ok()?;
        (id != 0).then_some((id, id))
    }
}

pub(super) fn has_frames(content: &InputContent) -> bool {
    content
        .tokens()
        .iter()
        .any(|span| span.token().id().starts_with(TOKEN_PREFIX))
}

pub(super) fn restore(chat: &str, plain: String, saved: Option<InputContent>) -> InputContent {
    saved
        .filter(|content| {
            content.text().as_str() == plain
                && content
                    .tokens()
                    .iter()
                    .filter(|span| span.token().id().starts_with(TOKEN_PREFIX))
                    .all(|span| scoped_ids(span.token().id().as_str(), chat).is_some())
        })
        .unwrap_or_else(|| InputContent::new(plain))
}

pub(super) fn format_wire_locator(frame: &FrameRef) -> String {
    if frame.is_nested() {
        let kind = frame.layer_kind.unwrap_or(FrameNodeKind::Frame).label();
        format!(
            "layer #{} ({kind}) in design frame #{}",
            frame.target_node_id(),
            frame.id
        )
    } else {
        format!("design frame #{}", frame.id)
    }
}

pub(super) fn format_wire_footer_entry(frame: &FrameRef) -> String {
    let base = format_wire_locator(frame);
    if frame.is_nested()
        && let (Some(w), Some(h)) = (frame.width, frame.height)
    {
        format!(
            "{base} [crop x={:.0} y={:.0} width={:.0} height={:.0}]",
            frame.x.max(0.),
            frame.y.max(0.),
            w.max(1.),
            h.max(1.)
        )
    } else {
        base
    }
}

pub(super) fn encode(
    content: &InputContent,
    owner: &str,
    mut live: impl FnMut(u64) -> Option<FrameRef>,
) -> Result<(String, Vec<FrameRef>), &'static str> {
    let plain = content.text().as_str();
    let mut output = String::with_capacity(plain.len());
    let mut refs = Vec::new();
    let mut start = 0;
    for tag in content
        .tokens()
        .iter()
        .filter(|tag| tag.token().id().starts_with(TOKEN_PREFIX))
    {
        let (frame_id, node_id) = scoped_ids(tag.token().id().as_str(), owner).ok_or(STALE)?;
        let frame = live(node_id)
            .filter(|f| {
                f.id == frame_id
                    && f.target_node_id() == node_id
                    && f.valid()
                    && f.belongs_to_chat(owner)
            })
            .ok_or(STALE)?;
        let range = tag.range();
        output.push_str(&plain[start..range.start]);
        // Layer titles are not bot addresses and cannot inject prompt text.
        output.push_str(&format_wire_locator(&frame));
        if !refs
            .iter()
            .any(|existing: &FrameRef| existing.target_node_id() == node_id)
        {
            refs.push(frame);
        }
        start = range.end;
    }
    output.push_str(&plain[start..]);
    Ok((output.trim().to_owned(), refs))
}

pub(super) fn insert(
    input: &mut TextareaState,
    range: Range<usize>,
    owner: &str,
    frame: &FrameRef,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) -> bool {
    if !frame.valid() || !frame.belongs_to_chat(owner) || !input.selected_range().is_empty() {
        return false;
    }
    let value = input.value();
    let Some(plan) = plan_bot_mention(value.as_str(), range.clone(), &frame.name) else {
        return false;
    };
    let end = range.start + plan.text.len();
    if input
        .replace_range_with_token(
            range,
            InlineToken::new(id_for(owner, frame.id, frame.target_node_id()), plan.text),
            window,
            cx,
        )
        .is_err()
    {
        // No plain-text fallback: its name would be ambiguous (or a bot).
        return false;
    }
    input.set_selected_range(end..end, cx);
    if plan.space_after {
        input.insert(" ", window, cx);
    }
    true
}

pub(super) fn render_token(
    token: &InlineToken,
    owner: &str,
    live: Option<&FrameRef>,
    has_live_board: bool,
    max_width: Pixels,
    selected: bool,
    t: Tokens,
) -> Option<AnyElement> {
    scoped_ids(token.id().as_str(), owner)?;
    let stale = has_live_board && live.is_none();
    let tint = c(if stale { t.warning } else { t.info });
    let icon = live.map(node_icon).unwrap_or(Icon::LayoutTemplate);
    let label = live
        .map(|node| gpui::SharedString::from(format!("@{}", node.name)))
        .unwrap_or_else(|| token.label().clone());
    Some(
        div()
            .max_w(max_width)
            .min_w_0()
            .px(zpx(4.))
            .flex()
            .items_center()
            .gap(zpx(3.))
            .rounded(zpx(4.))
            .border_1()
            .border_color(tint.opacity(if selected { 0.45 } else { 0.22 }))
            .bg(tint.opacity(if selected { 0.22 } else { 0.11 }))
            .text_color(tint)
            .t_small()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(div().flex_none().child(icon.el(zpx(11.))))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(stale, |d| d.line_through())
                    .child(label),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(chat: &str, id: u64, name: &str) -> FrameRef {
        FrameRef {
            id,
            name: name.into(),
            x: 0.,
            y: 0.,
            layer_id: None,
            layer_kind: Some(FrameNodeKind::Frame),
            frame_name: None,
            width: Some(1200.),
            height: Some(800.),
            board_chat_id: Some(chat.into()),
        }
    }

    fn nested(chat: &str, frame_id: u64, layer_id: u64, frame_name: &str, name: &str) -> FrameRef {
        FrameRef {
            id: frame_id,
            name: name.into(),
            x: 40.,
            y: 120.,
            layer_id: Some(layer_id),
            layer_kind: Some(FrameNodeKind::Frame),
            frame_name: Some(frame_name.into()),
            width: Some(360.),
            height: Some(240.),
            board_chat_id: Some(chat.into()),
        }
    }

    fn tagged(owner: &str, id: u64) -> InputContent {
        InputContent::new("@Reviewer, look at @Notes.")
            .with_token(0..9, InlineToken::new(id_for(owner, id, id), "@Reviewer"))
            .unwrap()
    }

    #[test]
    fn real_scoped_frame_never_routes_as_a_bot_but_raw_text_remains_unmodified() {
        let content = tagged("chat:a", 12);
        let encoded = encode(&content, "chat:a", |_| {
            Some(frame("chat:a", 12, "@Reviewer"))
        })
        .unwrap();
        assert_eq!(encoded.0, "design frame #12, look at @Notes.");
        assert_eq!(encoded.1.len(), 1);
        assert_eq!(
            encode(
                &InputContent::new(content.text().clone()),
                "chat:a",
                |_| unreachable!()
            )
            .unwrap()
            .0,
            "@Reviewer, look at @Notes."
        );
        assert_eq!(encode(&content, "chat", |_| unreachable!()), Err(STALE));
        assert_eq!(
            encode(&content, "chat:a", |_| Some(frame(
                "chat:b", 12, "Reviewer"
            ))),
            Err(STALE)
        );
        assert_eq!(
            encode(&content, "chat:a", |_| Some(frame(
                "chat:a", 13, "Reviewer"
            ))),
            Err(STALE)
        );
        assert_eq!(encode(&content, "chat:a", |_| None), Err(STALE));
    }

    #[test]
    fn nested_component_token_encodes_safely_with_crop_footer() {
        let content = InputContent::new("Update @Pricing Card.")
            .with_token(
                7..20,
                InlineToken::new(id_for("chat-a", 12, 47), "@Pricing Card"),
            )
            .unwrap();
        let target = nested("chat-a", 12, 47, "Landing Page", "Pricing Card");
        let (wire, refs) = encode(&content, "chat-a", |id| (id == 47).then(|| target.clone())).unwrap();
        assert_eq!(wire, "Update layer #47 (frame) in design frame #12.");
        assert_eq!(refs, vec![target.clone()]);
        assert_eq!(
            format_wire_footer_entry(&target),
            "layer #47 (frame) in design frame #12 [crop x=40 y=120 width=360 height=240]"
        );
    }

    #[test]
    fn opening_another_chat_or_loading_changed_draft_text_never_imports_references() {
        let content = tagged("chat:a", 12);
        let plain = content.text().to_string();
        assert_eq!(
            restore("chat:a", plain.clone(), Some(content.clone())),
            content
        );
        assert!(!has_frames(&restore(
            "chat:b",
            plain,
            Some(content.clone())
        )));
        assert!(!has_frames(&restore(
            "chat:a",
            "other draft".into(),
            Some(content)
        )));
    }

    #[test]
    fn node_query_and_ranking_support_selected_drilldown_and_ids() {
        let text = "Edit @地図 cover";
        assert_eq!(query(text, text.len(), []), Some((5, "地図 cover")));
        assert_eq!(query("u@mail", 6, []), None);
        assert_eq!(query("@Desktop", 8, [0..8]), None);
        let nodes = [
            frame("chat", 12, "Landing Page"),
            nested("chat", 12, 47, "Landing Page", "Pricing Card"),
            nested("chat", 12, 48, "Landing Page", "Primary CTA"),
            frame("chat", 24, "Mobile Checkout"),
        ];
        let ids = |ranked: Vec<FrameRef>| {
            ranked
                .into_iter()
                .map(|node| node.target_node_id())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(rank_nodes(nodes.clone(), &[47], "")), [47, 12, 24, 48]);
        assert_eq!(
            ids(rank_nodes(nodes.clone(), &[], "Landing Page/pri")),
            [47, 48]
        );
        assert_eq!(ids(rank_nodes(nodes, &[], "#47")), [47]);
    }
}
