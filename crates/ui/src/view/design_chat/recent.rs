//! Passive, bounded latest-chat view above the standard floating composer.
use std::time::{Duration, Instant};

use gpui::{AnyElement, IntoElement, ScrollHandle, SharedString, Window, div, prelude::*};
use keel_proto::ChatStatus;
use keel_theme::Tokens;

use crate::style::{KeelStyled, c, zpx};
use crate::view::{KeelWindow, main_pane::InlineLoader};

#[derive(Default)]
pub(in crate::view) struct DesignChatRecent {
    owner: Option<(String, u64)>,
    scroll: ScrollHandle,
    tail: Option<String>,
    running: bool,
    outgoing: Option<OutgoingArrival>,
}

struct OutgoingArrival {
    message_id: String,
    published_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ArrivalLook {
    opacity: f32,
    offset: f32,
}

fn outgoing_look(elapsed: Duration, reduced: bool) -> Option<ArrivalLook> {
    let duration = crate::motion::FAST;
    if reduced || elapsed >= duration {
        return None;
    }
    let progress = crate::motion::ease_out_strong(elapsed.as_secs_f32() / duration.as_secs_f32());
    Some(ArrivalLook {
        opacity: 0.72 + 0.28 * progress,
        offset: 2. * (1. - progress),
    })
}

impl DesignChatRecent {
    fn follow_owner(&mut self, chat: &str, generation: u64) {
        if !self
            .owner
            .as_ref()
            .is_some_and(|(id, epoch)| id == chat && *epoch == generation)
        {
            *self = Self {
                owner: Some((chat.to_owned(), generation)),
                ..Self::default()
            };
        }
    }

    pub(in crate::view) fn local_user_published(
        &mut self,
        chat: &str,
        generation: u64,
        message_id: &str,
        now: Instant,
    ) {
        self.follow_owner(chat, generation);
        self.outgoing = Some(OutgoingArrival {
            message_id: message_id.to_owned(),
            published_at: now,
        });
    }

    pub(super) fn clear_outgoing(&mut self) {
        self.outgoing = None;
    }

    fn outgoing_for(&mut self, now: Instant, reduced: bool) -> Option<(&str, ArrivalLook)> {
        let elapsed = now.saturating_duration_since(self.outgoing.as_ref()?.published_at);
        let Some(look) = outgoing_look(elapsed, reduced) else {
            self.clear_outgoing();
            return None;
        };
        Some((self.outgoing.as_ref()?.message_id.as_str(), look))
    }

    fn follow(&mut self, chat: &str, generation: u64, tail: Option<&str>, running: bool) {
        self.follow_owner(chat, generation);
        // Never reset scrolling on every animation frame or arriving token.
        if self.tail.as_deref() != tail || (running && !self.running) {
            self.tail = tail.map(str::to_owned);
            self.scroll.scroll_to_bottom();
        }
        self.running = running;
    }
}

impl KeelWindow {
    pub(in crate::view) fn render_design_chat_recent(
        &mut self,
        t: Tokens,
        window: &mut Window,
    ) -> Option<AnyElement> {
        if !self.design_chat_full_view() {
            return None;
        }
        let owner = self.current_chat.as_deref()?;
        let recent = latest_messages(self.msg_order.iter().rev().take(60).filter_map(|id| {
            let entry = self.messages.get(id)?;
            Some((
                id.as_str(),
                entry.role.as_str(),
                entry.blocks.full_text.as_str(),
                entry.images.len(),
            ))
        }));
        let running = self.client.is_some() && self.active_status() == Some(ChatStatus::Running);
        let reduced = self.reduced();
        let state = &mut self.right_panel.design_chat.recent;
        state.follow(
            owner,
            self.chat_gen,
            recent.last().map(|message| message.id.as_str()),
            running,
        );
        if recent.is_empty() && !running {
            return None;
        }
        let scroll = state.scroll.clone();
        let status_slot = status_index(&recent);
        let outgoing = state.outgoing_for(Instant::now(), reduced);
        let mut animating = false;
        let mut rows: Vec<_> = recent
            .into_iter()
            .map(|message| {
                let look = outgoing.and_then(|(id, look)| {
                    (message.author == Author::User && message.id == id).then_some(look)
                });
                animating |= look.is_some();
                message.render(t, look)
            })
            .collect();
        if animating {
            window.request_animation_frame();
        }
        if running {
            rows.insert(status_slot, self.render_design_chat_recent_status(t));
        }
        Some(
            div()
                .id("design-chat-recent")
                .role(gpui::Role::Group)
                .aria_label("Recent chat")
                .w_full()
                .max_h(zpx(104.))
                .min_h_0()
                .flex_shrink(1.)
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(zpx(7.))
                        .px(zpx(16.))
                        .py(zpx(10.))
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    fn render_design_chat_recent_status(&self, t: Tokens) -> AnyElement {
        let (since, seed) = self.loader_seed;
        // Main replaces this line with its live trace header during work.
        // Use the same progress wording without duplicating the trace.
        let label = self.model_retries.label().or_else(|| {
            self.transcript
                .has_live_turn_summary()
                .then(|| self.step_line.as_ref().map(|line| line.shown.as_str()))
                .flatten()
                .filter(|label| !label.trim().is_empty())
        });
        let loader = InlineLoader {
            tokens: t,
            verbs: self.loader_verbs,
            since,
            seed,
            reduced: self.reduced(),
            look: None,
            bot: None,
            extra_bots: Vec::new(),
        };
        div()
            .id("design-chat-recent-loader")
            .role(gpui::Role::Status)
            .flex_none()
            .child(loader.render_compact(self.clock_epoch, label))
            .into_any_element()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Author {
    User,
    Assistant,
    Error,
}

impl Author {
    fn from_role(role: &str) -> Option<Self> {
        match role {
            "user" => Some(Self::User),
            "assistant" => Some(Self::Assistant),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::User => "Your message",
            Self::Assistant => "Assistant reply",
            Self::Error => "Chat error",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RecentMessage {
    id: String,
    author: Author,
    excerpt: String,
}

impl RecentMessage {
    fn render(self, t: Tokens, arrival: Option<ArrivalLook>) -> AnyElement {
        let is_user = self.author == Author::User;
        div()
            .id(SharedString::from(format!(
                "design-chat-recent-{}",
                self.id
            )))
            .role(gpui::Role::Group)
            .aria_label(self.author.label())
            .min_w_0()
            .flex_none()
            .overflow_hidden()
            .t_small()
            .line_clamp(2)
            .when(is_user, |d| {
                d.self_end()
                    .max_w(gpui::relative(0.9))
                    .rounded(zpx(8.))
                    .px(zpx(7.))
                    .py(zpx(3.))
                    .bg(c(t.hover))
            })
            .when(!is_user, |d| d.w_full())
            .text_color(c(if self.author == Author::Error {
                t.warning
            } else {
                t.text
            }))
            // A relative paint offset leaves the row's flex slot, divider,
            // and bottom-anchored composer at their final layout immediately.
            .when_some(arrival, |d, look| {
                d.opacity(look.opacity).relative().top(zpx(look.offset))
            })
            .child(self.excerpt)
            .into_any_element()
    }
}

/// One prompt and one reply (or terminal error), in their actual order.
/// A previous reply may precede a new prompt while its own reply is pending.
fn latest_messages<'a>(
    newest_first: impl Iterator<Item = (&'a str, &'a str, &'a str, usize)>,
) -> Vec<RecentMessage> {
    let mut has_prompt = false;
    let mut has_reply = false;
    let mut latest = Vec::with_capacity(2);
    for (id, role, text, images) in newest_first {
        let Some(author) = Author::from_role(role) else {
            continue;
        };
        let is_prompt = author == Author::User;
        let slot = if is_prompt {
            &mut has_prompt
        } else {
            &mut has_reply
        };
        if *slot {
            continue;
        }
        let mut excerpt = excerpt(text, if is_prompt { 140 } else { 220 });
        if excerpt.is_empty() && is_prompt && images > 0 {
            excerpt = match images {
                1 => "1 image attached".into(),
                n => format!("{n} images attached"),
            };
        }
        if excerpt.is_empty() {
            continue;
        }
        *slot = true;
        latest.push(RecentMessage {
            id: id.to_owned(),
            author,
            excerpt,
        });
        if has_prompt && has_reply {
            break;
        }
    }
    latest.reverse();
    latest
}

fn status_index(messages: &[RecentMessage]) -> usize {
    messages
        .iter()
        .rposition(|message| message.author == Author::User)
        .map_or(messages.len(), |index| index + 1)
}

fn excerpt(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    let mut fence = None;
    let mut has_code = false;
    for line in text.lines() {
        let line = line.trim();
        let marker = if line.starts_with("```") {
            Some('`')
        } else if line.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        if let Some(marker) = marker {
            if fence == Some(marker) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
                has_code = true;
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        for word in line
            .trim_start_matches(['#', '>', ' '])
            .split_whitespace()
            .map(|word| word.trim_matches(['*', '`']))
            .filter(|word| !word.is_empty())
        {
            if used > 0 {
                if used == limit {
                    out.push('…');
                    return out;
                }
                out.push(' ');
                used += 1;
            }
            for ch in word.chars() {
                if used == limit {
                    out.push('…');
                    return out;
                }
                out.push(ch);
                used += 1;
            }
        }
    }
    if out.is_empty() && has_code {
        return "Code block".into();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_chat_keeps_real_prompt_and_reply_in_order() {
        let rows = latest_messages(
            [
                ("tool", "tool", "Not visible", 0),
                ("empty", "assistant", "\n", 0),
                ("answer", "assistant", "Current reply", 0),
                ("older-text", "assistant", "Previous prose block", 0),
                ("prompt", "user", "Current prompt", 0),
                ("private", "control", "Unshown", 0),
                ("old-prompt", "user", "An older prompt", 0),
            ]
            .into_iter(),
        );
        assert_eq!(
            rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["prompt", "answer"]
        );
        assert_eq!(status_index(&rows), 1);
    }

    #[test]
    fn latest_chat_keeps_previous_reply_before_new_attachment_prompt() {
        let rows = latest_messages(
            [
                ("prompt", "user", "", 2),
                ("reply", "assistant", "Previous reply", 0),
                ("old-prompt", "user", "Previous prompt", 0),
            ]
            .into_iter(),
        );
        assert_eq!(
            rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["reply", "prompt"]
        );
        assert_eq!(rows[1].excerpt, "2 images attached");
        assert_eq!(status_index(&rows), 2);
    }

    #[test]
    fn latest_chat_surfaces_error_instead_of_stale_answer() {
        let rows = latest_messages(
            [
                ("err", "error", "Turn failed", 0),
                ("prompt", "user", "Current prompt", 0),
                ("reply", "assistant", "Previous reply", 0),
            ]
            .into_iter(),
        );
        assert_eq!(rows[1].author, Author::Error);
        assert_eq!(rows[1].excerpt, "Turn failed");
        assert_eq!(status_index(&[]), 0);
    }

    #[test]
    fn latest_chat_excerpts_keep_unicode_and_skip_fenced_source() {
        assert_eq!(excerpt("### Màlaga\n  **咖啡**", 60), "Màlaga 咖啡");
        assert_eq!(excerpt("~~~\nsource\n~~~", 60), "Code block");
        assert_eq!(excerpt("A\n```\ncode\n```\nB", 60), "A B");
        assert_eq!(excerpt("😀😀😀😀", 3), "😀😀😀…");
    }

    #[test]
    fn local_outgoing_arrival_is_fast_and_never_replays_on_streaming_updates() {
        let now = Instant::now();
        let mut state = DesignChatRecent::default();
        state.follow("a", 1, Some("previous"), false);
        assert!(state.outgoing_for(now, false).is_none());
        state.local_user_published("a", 1, "sent", now);
        state.follow("a", 1, Some("sent"), true);
        let (id, start) = state.outgoing_for(now, false).unwrap();
        assert_eq!(id, "sent");
        assert_eq!(
            start,
            ArrivalLook {
                opacity: 0.72,
                offset: 2.
            }
        );
        state.follow("a", 1, Some("assistant-stream"), true);
        let (_, halfway) = state
            .outgoing_for(now + crate::motion::FAST / 2, false)
            .unwrap();
        assert!(halfway.opacity > start.opacity && halfway.opacity <= 1.);
        assert!(halfway.offset < start.offset && halfway.offset >= 0.);
        assert!(
            state
                .outgoing_for(now + crate::motion::FAST, false)
                .is_none()
        );
        state.follow("a", 1, Some("new-assistant-text"), true);
        assert!(
            state
                .outgoing_for(now + crate::motion::FAST, false)
                .is_none()
        );
    }

    #[test]
    fn rapid_local_publications_replace_the_animation_with_the_current_user_row() {
        let now = Instant::now();
        let mut state = DesignChatRecent::default();
        state.local_user_published("chat", 7, "first", now);
        state.follow("chat", 7, Some("first"), true);
        assert_eq!(state.outgoing_for(now, false).unwrap().0, "first");

        let second = now + Duration::from_millis(35);
        state.local_user_published("chat", 7, "second", second);
        state.follow("chat", 7, Some("second"), true);
        let (id, look) = state.outgoing_for(second, false).unwrap();
        assert_eq!(id, "second");
        assert_eq!(look.offset, 2.);
        assert_eq!(
            state
                .outgoing_for(now + crate::motion::FAST, false)
                .unwrap()
                .0,
            "second"
        );
        assert!(
            state
                .outgoing_for(second + crate::motion::FAST, false)
                .is_none()
        );
    }

    #[test]
    fn outgoing_arrival_does_not_cross_owners_generations_or_reduced_motion() {
        let now = Instant::now();
        let mut state = DesignChatRecent::default();
        state.local_user_published("a", 1, "sent", now);
        state.follow("b", 1, Some("sent"), true);
        assert!(state.outgoing_for(now, false).is_none());

        state.local_user_published("b", 1, "sent", now);
        state.follow("b", 2, Some("sent"), true);
        assert!(state.outgoing_for(now, false).is_none());

        state.local_user_published("b", 2, "sent-again", now);
        assert!(state.outgoing_for(now, true).is_none());
        assert!(state.outgoing_for(now, false).is_none());
        state.local_user_published("b", 2, "fresh", now);
        state.clear_outgoing();
        assert!(state.outgoing_for(now, false).is_none());
    }

    #[test]
    fn latest_chat_scroll_is_discarded_on_chat_or_generation_change() {
        let mut state = DesignChatRecent::default();
        state.follow("a", 1, Some("row"), false);
        state.scroll.set_offset(gpui::point(zpx(0.), zpx(-19.)));
        state.follow("a", 1, Some("row"), false);
        assert_eq!(state.scroll.offset().y, zpx(-19.));
        state.follow("b", 1, Some("row"), false);
        assert_eq!(state.scroll.offset().y, zpx(0.));
        state.scroll.set_offset(gpui::point(zpx(0.), zpx(-12.)));
        state.follow("b", 2, Some("row"), false);
        assert_eq!(state.scroll.offset().y, zpx(0.));
    }
}
