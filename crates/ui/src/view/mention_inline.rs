//! A picked `@bot` lands in the composer's text where the caret is, as one
//! atomic inline token (gpui-base `InlineToken`): it flows with the words,
//! moves and deletes as a unit, and draws as the same pill the transcript uses
//! for a sent `@Name`.
//!
//! The token's text is exactly `@Name`, so the sent message keeps the mention
//! where it was typed and routing needs no extra state: the text already names
//! the bot (`send_target`, the engine's `mentioned_bots`). Plain text with the
//! same `@Name`, typed or pasted, behaves identically, minus the pill.

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{Context, IntoElement, Window, prelude::*};
use gpui_base::input::{InlineToken, Textarea, TextareaState};
use keel_proto::bots::Bot;
use keel_theme::Tokens;

use super::KeelWindow;
use crate::style::c;

/// Token ids are `bot:<bot id>`, so a pill can find its bot again.
const TOKEN_PREFIX: &str = "bot:";

/// What replaces the typed `@word`: the token's text, and whether a space
/// should follow it so typing carries on after the pill.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BotMentionInsert {
    pub text: String,
    pub space_after: bool,
}

/// The edit for picking `name` over `range` (the `@` through the caret) of
/// `value`. `None` when the range is not a clean slice of the text.
pub(super) fn plan_bot_mention(
    value: &str,
    range: Range<usize>,
    name: &str,
) -> Option<BotMentionInsert> {
    let name = name.trim();
    let clean = range.start <= range.end
        && range.end <= value.len()
        && value.is_char_boundary(range.start)
        && value.is_char_boundary(range.end);
    if name.is_empty() || !clean {
        return None;
    }
    // A space after, unless the next character already separates or ends the
    // mention (`@Sift, ...`, `@Sift!`).
    let space_after = value[range.end..]
        .chars()
        .next()
        .is_none_or(|ch| !ch.is_whitespace() && !matches!(ch, '.' | ',' | '!' | '?' | ';' | ':'));
    Some(BotMentionInsert {
        text: format!("@{name}"),
        space_after,
    })
}

/// Whether `at` falls inside one of `tokens`: the `@` of a pill is not the
/// start of a new mention, so it must not reopen the `@` menu.
pub(super) fn inside_token(tokens: impl IntoIterator<Item = Range<usize>>, at: usize) -> bool {
    tokens.into_iter().any(|range| range.contains(&at))
}

impl KeelWindow {
    /// Replace the typed `@word` (from `at` to the caret) with `bot` as an
    /// inline pill, and a space after it so typing carries on. If the field
    /// cannot take a token right now (an IME mid-composition), plain `@Name`
    /// text goes in instead: it still names the bot, it just has no pill.
    pub(super) fn insert_bot_mention(
        &mut self,
        at: usize,
        bot: &Bot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.update(cx, |input, cx| {
            let end = input.cursor().max(at);
            insert_bot_token(input, at..end, bot, window, cx);
        });
    }

    /// The composer's text area, drawing each inline `@bot` token as the
    /// transcript's mention pill. Only the bots the text actually holds are
    /// looked up, so an ordinary composer pays nothing per frame.
    pub(super) fn composer_textarea(&self, t: Tokens, cx: &gpui::App) -> Textarea {
        let owner = self.current_chat.clone();
        let field = &self.composer;
        let max_width = gpui::px(if self.design_chat_full_view() {
            150.
        } else {
            260.
        });
        let mut shown: HashMap<String, (Bot, Option<PathBuf>)> = HashMap::new();
        let mut live_frames: HashMap<u64, keel_proto::design_frames::FrameRef> = HashMap::new();
        let live_board = owner
            .as_deref()
            .and_then(|chat| self.existing_design_editor(chat));
        let has_live_board = live_board.is_some();
        for span in field.read(cx).tokens() {
            if let Some(id) = span.token().id().strip_prefix(TOKEN_PREFIX)
                && !shown.contains_key(id)
                && let Some(bot) = self.bots.store.by_id(id)
            {
                shown.insert(id.to_string(), (bot.clone(), self.bot_avatar_path(bot)));
            } else if let Some(chat) = owner.as_deref()
                && let Some((_, node_id)) = super::frame_mentions::scoped_ids(span.token().id().as_str(), chat)
                && let Some(board) = &live_board
                && !live_frames.contains_key(&node_id)
                && let Some(live) = board.read(cx).composer_node(chat, node_id)
            {
                live_frames.insert(node_id, live);
            }
        }
        let shown = Rc::new(shown);
        let live_frames = Rc::new(live_frames);
        let (clock_epoch, reduced) = (self.clock_epoch, self.reduced());
        Textarea::new(field).token(move |ctx, _, _| {
            let token = ctx.token();
            if let Some(chat) = owner.as_deref()
                && let Some((_, node_id)) = super::frame_mentions::scoped_ids(token.id().as_str(), chat)
                && let Some(element) = super::frame_mentions::render_token(
                    token,
                    chat,
                    live_frames.get(&node_id),
                    has_live_board,
                    max_width,
                    ctx.is_selected(),
                    t,
                )
            {
                return element;
            }
            let found = token
                .id()
                .strip_prefix(TOKEN_PREFIX)
                .and_then(|id| shown.get(id));
            match found {
                Some((bot, avatar)) => {
                    let accent = c(bot.appearance.color.accent_rgba());
                    crate::transcript::bot_chip(
                        &ctx.range().start.to_string(),
                        bot,
                        t,
                        max_width,
                        avatar.as_deref(),
                        clock_epoch,
                        reduced,
                        token.label().clone(),
                    )
                    // Selected with the surrounding text: the border takes the
                    // bot's full accent.
                    .when(ctx.is_selected(), |pill| pill.border_color(accent))
                    .into_any_element()
                }
                // A bot deleted since the pill was made: its label, unstyled.
                None => gpui::div().child(token.label().clone()).into_any_element(),
            }
        })
    }
}

pub(super) fn insert_bot_token(
    input: &mut TextareaState,
    range: Range<usize>,
    bot: &Bot,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let value = input.value();
    let Some(plan) = plan_bot_mention(value.as_str(), range.clone(), &bot.name) else {
        return;
    };
    let at = range.start;
    let token = InlineToken::new(format!("{TOKEN_PREFIX}{}", bot.id), plan.text.clone());
    if input
        .replace_range_with_token(range.clone(), token, window, cx)
        .is_ok()
    {
        let end = input
            .tokens()
            .iter()
            .find(|span| span.range().start == at)
            .map_or(at + plan.text.len(), |span| span.range().end);
        input.set_selected_range(end..end, cx);
    } else {
        input.set_selected_range(range, cx);
        input.replace(plan.text, window, cx);
    }
    if plan.space_after {
        input.insert(" ", window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{send_target, with_refs};

    fn bot(id: &str, name: &str) -> Bot {
        Bot {
            id: id.into(),
            builtin: false,
            name: name.into(),
            tagline: String::new(),
            system_prompt: String::new(),
            anti_jobs: Vec::new(),
            chat_id: None,
            appearance: keel_proto::bots::BotAppearance::default(),
            avatar: None,
            created_at: 0,
        }
    }

    fn plan(value: &str, range: Range<usize>, name: &str) -> Option<(String, bool)> {
        plan_bot_mention(value, range, name).map(|p| (p.text, p.space_after))
    }

    #[test]
    fn a_pick_replaces_the_typed_word_and_adds_a_space_at_the_end() {
        // "hello @si" with the caret at the end: `@si` becomes `@Sift `.
        assert_eq!(
            plan("hello @si", 6..9, "Sift"),
            Some(("@Sift".into(), true))
        );
        // A bare `@`.
        assert_eq!(plan("@", 0..1, "Sift"), Some(("@Sift".into(), true)));
    }

    #[test]
    fn a_mid_sentence_pick_keeps_what_follows_and_only_spaces_when_needed() {
        // Before a space or punctuation the next character already separates.
        assert_eq!(
            plan("hi @s there", 3..5, "Sift"),
            Some(("@Sift".into(), false))
        );
        assert_eq!(plan("hi @s!", 3..5, "Sift"), Some(("@Sift".into(), false)));
        assert_eq!(
            plan("hi @s, ok", 3..5, "Sift"),
            Some(("@Sift".into(), false))
        );
        // Glued to a word it would swallow, a space goes in.
        assert_eq!(
            plan("hi @sthere", 3..5, "Sift"),
            Some(("@Sift".into(), true))
        );
    }

    #[test]
    fn names_are_trimmed_may_have_spaces_and_must_not_be_empty() {
        assert_eq!(
            plan("@c", 0..2, "  Code Scout "),
            Some(("@Code Scout".into(), true))
        );
        assert_eq!(plan("@c", 0..2, "   "), None);
    }

    #[test]
    fn a_range_off_the_text_or_inside_a_character_plans_nothing() {
        assert_eq!(plan("hi", 0..9, "Sift"), None);
        assert_eq!(plan("hi", 2..1, "Sift"), None);
        // `é` is two bytes: byte 1 is inside it.
        assert_eq!(plan("é@", 1..3, "Sift"), None);
        assert_eq!(plan("é @s", 3..5, "Sift"), Some(("@Sift".into(), true)));
    }

    #[test]
    fn a_pill_s_own_at_sign_is_not_a_new_mention() {
        let pills = [6..11, 20..26];
        assert!(inside_token(pills.iter().cloned(), 6));
        assert!(inside_token(pills.iter().cloned(), 24));
        assert!(!inside_token(pills.iter().cloned(), 5));
        assert!(!inside_token(pills.iter().cloned(), 11));
        assert!(!inside_token([], 0));
    }

    #[test]
    fn the_sent_text_keeps_the_mention_where_it_was() {
        let mut store = keel_proto::bots::BotsStore::default();
        store.bots.push(bot("sift", "Sift"));
        store.bots.push(bot("bevel", "Bevel"));

        // What the composer holds after picking in the middle: the mention is
        // already text, so sending adds nothing and moves nothing.
        let typed = "can you say hi to @Bevel, thanks";
        assert_eq!(with_refs(typed, &[]), typed);
        assert_eq!(send_target(typed, &store, None), None);

        assert_eq!(with_refs("@Sift yooo", &[]), "@Sift yooo");
        assert_eq!(with_refs("yooo @Sift", &[]), "yooo @Sift");
        assert_eq!(
            send_target("@Sift yooo", &store, None).as_deref(),
            Some("sift")
        );
        assert_eq!(send_target("yooo @Sift", &store, None), None);

        // Only the leading tag addresses a recipient.
        let two = "@Sift look, then @Bevel review";
        assert_eq!(with_refs(two, &[]), two);
        assert_eq!(send_target(two, &store, None).as_deref(), Some("sift"));
    }
}
