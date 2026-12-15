//! Native Design Frame references in the regular composer's one textbox.
//! Labels are user-facing. Only scoped editor tokens become numeric references
//! at send time: raw/pasted @ names do not authorize a board lookup.
use std::ops::Range;

use gpui::{AnyElement, Context, Pixels, Window, div, prelude::*};
use gpui_base::input::{InlineToken, InputContent, TextareaState};
use keel_proto::design_frames::FrameRef;
use keel_theme::Tokens;

use super::mention_inline::plan_bot_mention;
use crate::style::{KeelStyled, c, zpx};

const TOKEN_PREFIX: &str = "design-frame:";
const MAX_FRAMES: usize = 6;
pub(super) const STALE: &str =
    "A tagged frame is no longer available in this chat. Remove its tag to send.";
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

pub(super) fn rank_frames(
    frames: impl IntoIterator<Item = FrameRef>,
    query: &str,
) -> Vec<FrameRef> {
    let query = query.to_lowercase();
    let mut ranked = Vec::<(u8, FrameRef)>::new();
    for frame in frames {
        let name = frame.name.to_lowercase();
        let score = if query.is_empty() || name == query {
            0
        } else if let Some(id) = query.strip_prefix('#') {
            if !frame.id.to_string().starts_with(id) {
                continue;
            }
            1
        } else if name.starts_with(query.as_str()) {
            1
        } else if name.contains(query.as_str()) {
            2
        } else {
            continue;
        };
        let index = ranked.partition_point(|(other, _)| *other <= score);
        if index < MAX_FRAMES {
            ranked.insert(index, (score, frame));
            ranked.truncate(MAX_FRAMES);
            if query.is_empty() && ranked.len() == MAX_FRAMES {
                break;
            }
        }
    }
    ranked.into_iter().map(|(_, frame)| frame).collect()
}

fn id_for(chat: &str, id: u64) -> String {
    // A length-prefixed chat scope allows every valid chat-id delimiter.
    format!("{TOKEN_PREFIX}{}:{chat}:{id}", chat.len())
}

fn scoped_id(token: &str, chat: &str) -> Option<u64> {
    let (length, rest) = token.strip_prefix(TOKEN_PREFIX)?.split_once(':')?;
    if chat.is_empty() || length.parse::<usize>().ok()? != chat.len() {
        return None;
    }
    let id: u64 = rest.strip_prefix(chat)?.strip_prefix(':')?.parse().ok()?;
    (id != 0).then_some(id)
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
                    .all(|span| scoped_id(span.token().id().as_str(), chat).is_some())
        })
        .unwrap_or_else(|| InputContent::new(plain))
}

pub(super) fn encode(
    content: &InputContent,
    owner: &str,
    mut live: impl FnMut(u64) -> Option<FrameRef>,
) -> Result<String, &'static str> {
    let plain = content.text().as_str();
    let mut output = String::with_capacity(plain.len());
    let mut start = 0;
    for tag in content
        .tokens()
        .iter()
        .filter(|tag| tag.token().id().starts_with(TOKEN_PREFIX))
    {
        let id = scoped_id(tag.token().id().as_str(), owner).ok_or(STALE)?;
        live(id)
            .filter(|frame| frame.id == id && frame.valid() && frame.belongs_to_chat(owner))
            .ok_or(STALE)?;
        let range = tag.range();
        output.push_str(&plain[start..range.start]);
        // Frame titles are not bot addresses and cannot inject prompt text.
        output.push_str(&format!("design frame #{id}"));
        start = range.end;
    }
    output.push_str(&plain[start..]);
    Ok(output.trim().to_owned())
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
            InlineToken::new(id_for(owner, frame.id), plan.text),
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
    max_width: Pixels,
    selected: bool,
    t: Tokens,
) -> Option<AnyElement> {
    scoped_id(token.id().as_str(), owner)?;
    Some(
        div()
            .max_w(max_width)
            .min_w_0()
            .px(zpx(4.))
            .rounded(zpx(4.))
            .bg(c(t.info).opacity(if selected { 0.22 } else { 0.11 }))
            .text_color(c(t.info))
            .t_small()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(token.label().clone())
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
            board_chat_id: Some(chat.into()),
        }
    }

    fn tagged(owner: &str, id: u64) -> InputContent {
        InputContent::new("@Reviewer, look at @Notes.")
            .with_token(0..9, InlineToken::new(id_for(owner, id), "@Reviewer"))
            .unwrap()
    }

    #[test]
    fn real_scoped_frame_never_routes_as_a_bot_but_raw_text_remains_unmodified() {
        let content = tagged("chat:a", 12);
        assert_eq!(
            encode(&content, "chat:a", |_| Some(frame(
                "chat:a",
                12,
                "@Reviewer"
            ))),
            Ok("design frame #12, look at @Notes.".into())
        );
        assert_eq!(
            encode(
                &InputContent::new(content.text().clone()),
                "chat:a",
                |_| unreachable!()
            ),
            Ok("@Reviewer, look at @Notes.".into())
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
    fn frame_query_and_ranking_support_multilingual_and_duplicate_names() {
        let text = "Edit @地図 cover";
        assert_eq!(query(text, text.len(), []), Some((5, "地図 cover")));
        assert_eq!(query("u@mail", 6, []), None);
        assert_eq!(query("@Desktop", 8, [0..8]), None);
        let frames = [
            frame("chat", 2, "地図 cover detail"),
            frame("chat", 3, "地図 cover"),
            frame("chat", 4, "地図 cover"),
        ];
        let ids =
            |ranked: Vec<FrameRef>| ranked.into_iter().map(|frame| frame.id).collect::<Vec<_>>();
        assert_eq!(ids(rank_frames(frames.clone(), "地図 COVER")), [3, 4, 2]);
        assert_eq!(ids(rank_frames(frames, "#4")), [4]);
    }
}
