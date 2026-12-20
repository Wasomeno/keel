//! Sidebar session previews, derived from the live chat, question and checkout.
use crate::icons::Icon;
use crate::state::{AppState, ChatItem, DiffItem};
use crate::style::{MONO, c, zpx};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, Styled, Window, div, point,
    prelude::*, px,
};
use keel_proto::DisplayStatus;
use keel_theme::Tokens;
use std::time::{Duration, Instant};

pub const SUMMARY_CARD_WIDTH: f32 = 340.;

/// Timing constants for chat session summary card interactions and sleek motion.
/// Embodies Emil Kowalski's interaction craft:
/// - 350ms warm-up delay before initial entrance
/// - 500ms warm window for instant adjacent switches
/// - 160ms entrance on `cubic-bezier(0.23, 1, 0.32, 1)` with origin-aware horizontal drift
/// - 120ms exit on ease-out with subtle retraction
pub const SUMMARY_HOVER_DELAY: Duration = Duration::from_millis(350);
pub const SUMMARY_WARM_WINDOW: Duration = Duration::from_millis(500);
pub const SUMMARY_ENTER_MS: f32 = 160.0;
pub const SUMMARY_EXIT_MS: f32 = 120.0;
pub const SUMMARY_SWITCH_MS: f32 = 140.0;

/// Shared sidebar hover-card chrome; content and hit testing belong to the caller.
pub(super) fn hover_card_surface(t: Tokens) -> gpui::Div {
    div()
        .bg(c(t.floating))
        .border_1()
        .border_color(c(t.border))
        .rounded(crate::style::r_lg())
        .shadow(vec![gpui::BoxShadow {
            color: c(t.shadow),
            offset: point(px(0.), zpx(8.)),
            blur_radius: zpx(24.),
            spread_radius: zpx(-4.),
            inset: false,
        }])
}

/// Tracks hover and entrance/exit motion for session summary cards.
#[derive(Debug, Default)]
pub struct SessionSummaryHover {
    pending_leave: Option<Instant>,
    over_card: bool,
    /// Currently hovered chat row ID, and since when.
    hovered: Option<(String, Instant)>,
    /// Active popover: (chat ID, anchor y, shown at, animate entrance)
    shown: Option<(String, f32, Instant, bool)>,
    /// Transition between sessions: (from_chat_id, from_y, to_y, switched_at)
    transition: Option<(String, f32, f32, Instant)>,
    /// Leaving popover: (chat ID, anchor y, started leaving at)
    leaving: Option<(String, f32, Instant)>,
    /// When the last popover hid (for warm-up calculation).
    hidden_at: Option<Instant>,
    /// Clicked chat: suppressed until pointer leaves.
    suppressed: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SummaryMotionLook {
    pub chat_id: String,
    pub anchor_y: f32,
    pub opacity: f32,
    pub dx: f32,
    pub dy: f32,
    /// Content transition progress (0.0 just switched, 1.0 settled), and vertical parallax offset.
    pub content_opacity: f32,
    pub content_dy: f32,
    pub moving: bool,
}

impl SessionSummaryHover {
    fn defer_leave(&mut self, id: &str, now: Instant) -> bool {
        if !self.shown.as_ref().is_some_and(|s| s.0 == id) {
            return false;
        }
        self.hovered = None;
        if self.over_card {
            return false;
        }
        self.pending_leave = Some(now);
        true
    }

    fn card_enter(&mut self) {
        self.pending_leave = None;
        self.over_card = true;
    }

    pub(super) fn dismiss(&mut self) -> bool {
        let visible = self.shown.is_some() || self.leaving.is_some();
        self.clear();
        visible
    }

    /// Pointer entered (`on == true`) or left (`on == false`) chat `chat_id`.
    /// Returns `Some(delay)` if cold delay timer should be started.
    pub fn hover(
        &mut self,
        chat_id: String,
        anchor_y: f32,
        on: bool,
        now: Instant,
    ) -> Option<Duration> {
        if !on {
            if self.suppressed.as_deref() == Some(&chat_id) {
                self.suppressed = None;
            }
            if self.hovered.as_ref().is_some_and(|(h, _)| h == &chat_id) {
                self.hovered = None;
            }
            if self.over_card {
                return None;
            }
            if let Some((s, cur_anchor_y, _, _)) = &self.shown {
                if s == &chat_id {
                    let exit_y = if let Some(tr) = &self.transition {
                        let elapsed = now.saturating_duration_since(tr.3).as_secs_f32() * 1000.0
                            / SUMMARY_SWITCH_MS;
                        let p = crate::motion::ease_out_strong(elapsed.clamp(0.0, 1.0));
                        tr.1 + (tr.2 - tr.1) * p
                    } else {
                        *cur_anchor_y
                    };
                    self.transition = None;
                    self.shown = None;
                    self.leaving = Some((chat_id, exit_y, now));
                    self.hidden_at = Some(now);
                }
            }
            return None;
        }

        self.pending_leave = None;
        self.hovered = Some((chat_id.clone(), now));
        if self.suppressed.as_deref() == Some(&chat_id)
            || self
                .shown
                .as_ref()
                .is_some_and(|(s, _, _, _)| s == &chat_id)
        {
            return None;
        }

        if self.warm(now) {
            // Warm switch: sleek transition across adjacent chat sessions
            let (from_id, current_y) = if let Some(tr) = &self.transition {
                let elapsed =
                    now.saturating_duration_since(tr.3).as_secs_f32() * 1000.0 / SUMMARY_SWITCH_MS;
                let p = crate::motion::ease_out_strong(elapsed.clamp(0.0, 1.0));
                let cur = tr.1 + (tr.2 - tr.1) * p;
                (tr.0.clone(), cur)
            } else if let Some((active_id, active_y, _, _)) = &self.shown {
                (active_id.clone(), *active_y)
            } else if let Some((leave_id, leave_y, _)) = &self.leaving {
                (leave_id.clone(), *leave_y)
            } else {
                (chat_id.clone(), anchor_y)
            };

            self.leaving = None;
            if from_id != chat_id {
                self.transition = Some((from_id, current_y, anchor_y, now));
            }
            self.shown = Some((chat_id, anchor_y, now, false));
            return None;
        }

        Some(SUMMARY_HOVER_DELAY)
    }

    fn warm(&self, now: Instant) -> bool {
        self.shown.is_some()
            || self
                .hidden_at
                .is_some_and(|at| now.saturating_duration_since(at) < SUMMARY_WARM_WINDOW)
    }

    /// The hover delay that began at `since` ran out: show if pointer is still on that chat.
    pub fn ripen(&mut self, chat_id: &str, since: Instant, anchor_y: f32, now: Instant) -> bool {
        if self.hovered != Some((chat_id.to_string(), since))
            || self.shown.is_some()
            || self.suppressed.as_deref() == Some(chat_id)
            || now.saturating_duration_since(since) < SUMMARY_HOVER_DELAY
        {
            return false;
        }
        if self.leaving.as_ref().is_some_and(|(l, _, _)| l == chat_id) {
            self.leaving = None;
        }
        self.shown = Some((chat_id.to_string(), anchor_y, now, true));
        true
    }

    /// Click on a chat row: fade out immediately and suppress until pointer leaves.
    pub fn press(&mut self, chat_id: &str, now: Instant) {
        self.pending_leave = None;
        self.over_card = false;
        self.suppressed = Some(chat_id.to_string());
        if let Some((s, target_anchor_y, _, _)) = self.shown.take() {
            let current_y = if let Some(tr) = self.transition.take() {
                let elapsed =
                    now.saturating_duration_since(tr.3).as_secs_f32() * 1000.0 / SUMMARY_SWITCH_MS;
                let p = crate::motion::ease_out_strong(elapsed.clamp(0.0, 1.0));
                tr.1 + (tr.2 - tr.1) * p
            } else {
                target_anchor_y
            };
            self.leaving = Some((s, current_y, now));
            self.hidden_at = None;
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Which summary to draw now and its look: (chat_id, anchor_y, opacity, dx, dy, content_opacity, content_dy, moving).
    pub fn phase(&mut self, now: Instant, reduced: bool) -> Option<SummaryMotionLook> {
        if let Some((chat_id, anchor_y, at)) = &self.leaving {
            let x = now.saturating_duration_since(*at).as_secs_f32() * 1000.0 / SUMMARY_EXIT_MS;
            if reduced || x >= 1.0 {
                self.leaving = None;
                return None;
            }
            let p = crate::motion::ease_out(x.clamp(0.0, 1.0));
            return Some(SummaryMotionLook {
                chat_id: chat_id.clone(),
                anchor_y: *anchor_y,
                opacity: (1.0 - p).max(0.0),
                dx: -4.0 * p,
                dy: 0.0,
                content_opacity: 1.0,
                content_dy: 0.0,
                moving: true,
            });
        }

        let (chat_id, target_anchor_y, at, animate_entrance) = self.shown.as_ref()?;

        let (shell_opacity, shell_dx, shell_dy, shell_moving) = if *animate_entrance {
            let x = now.saturating_duration_since(*at).as_secs_f32() * 1000.0 / SUMMARY_ENTER_MS;
            if reduced || x >= 1.0 {
                (1.0, 0.0, 0.0, false)
            } else {
                let p = crate::motion::ease_out_strong(x.clamp(0.0, 1.0));
                (p, -4.0 * (1.0 - p), -3.0 * (1.0 - p), true)
            }
        } else {
            (1.0, 0.0, 0.0, false)
        };

        let (current_anchor_y, content_opacity, content_dy, trans_moving) = if let Some(tr) =
            &self.transition
        {
            let x = now.saturating_duration_since(tr.3).as_secs_f32() * 1000.0 / SUMMARY_SWITCH_MS;
            if reduced || x >= 1.0 {
                self.transition = None;
                (*target_anchor_y, 1.0, 0.0, false)
            } else {
                let p = crate::motion::ease_out_strong(x.clamp(0.0, 1.0));
                let cur_y = tr.1 + (tr.2 - tr.1) * p;
                let direction = if tr.2 >= tr.1 { 1.0 } else { -1.0 };
                let dy = -4.0 * direction * (1.0 - p);
                let opacity = (p / 0.75).min(1.0);
                (cur_y, opacity, dy, true)
            }
        } else {
            (*target_anchor_y, 1.0, 0.0, false)
        };

        Some(SummaryMotionLook {
            chat_id: chat_id.clone(),
            anchor_y: current_anchor_y,
            opacity: shell_opacity,
            dx: shell_dx,
            dy: shell_dy,
            content_opacity,
            content_dy,
            moving: shell_moving || trans_moving,
        })
    }
}

fn time_ago_str(updated_at: i64) -> String {
    let now = AppState::now_ms();
    let diff_s = (now - updated_at).max(0) / 1000;
    match diff_s {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86_400),
    }
}

fn status_label(status: DisplayStatus) -> &'static str {
    match status {
        DisplayStatus::Running => "Running",
        DisplayStatus::AwaitingInput => "Needs input",
        DisplayStatus::Aborted => "Stopped",
        DisplayStatus::Unknown => "Status unknown",
        DisplayStatus::Idle => "Idle",
    }
}

fn detail_text(title: &str, text: &str) -> Option<String> {
    // Bound work during animation frames even for a long assistant response.
    let excerpt = text.chars().take(512).collect::<String>();
    let text = excerpt.split_whitespace().collect::<Vec<_>>().join(" ");
    let stem = title.trim().trim_end_matches('…').trim_end_matches("...");
    if text.is_empty()
        || text.eq_ignore_ascii_case(title.trim())
        || (!stem.is_empty() && text.starts_with(stem) && stem != title.trim())
        || matches!(text.as_str(), "⚠ turn aborted" | "turn aborted")
    {
        return None;
    }
    Some(text)
}

fn changed(diff: &DiffItem) -> bool {
    diff.files > 0 || diff.additions > 0 || diff.deletions > 0
}

fn git_line(branch: &str, diff: Option<&DiffItem>, t: Tokens) -> Option<gpui::Div> {
    let diff = diff.filter(|d| changed(d));
    if branch.is_empty() && diff.is_none() {
        return None;
    }
    Some(
        div()
            .flex()
            .items_center()
            .gap(zpx(7.))
            .text_size(zpx(12.))
            .line_height(zpx(16.))
            .text_color(c(t.text_faint))
            .when(!branch.is_empty(), |row| {
                row.child(Icon::Branch.el(zpx(13.)))
                    .child(div().flex_1().min_w_0().truncate().child(branch.to_owned()))
            })
            .when_some(diff, |row, d| {
                row.when(d.files > 0, |row| {
                    row.child(div().flex_none().child(format!(
                        "{} {}",
                        d.files,
                        if d.files == 1 { "file" } else { "files" }
                    )))
                })
                .when(d.additions > 0, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .font_family(MONO)
                            .text_color(c(t.success))
                            .child(format!("+{}", d.additions)),
                    )
                })
                .when(d.deletions > 0, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .font_family(MONO)
                            .text_color(c(t.danger))
                            .child(format!("−{}", d.deletions)),
                    )
                })
            }),
    )
}

impl super::KeelWindow {
    // Resolve each field from its live owner. A checkout can change without a turn ending.
    pub(super) fn preview_detail(&self, chat: &ChatItem, status: DisplayStatus) -> Option<String> {
        let current = self.current_chat.as_deref() == Some(chat.id.as_str());
        let last = || self.msg_order.last().and_then(|id| self.messages.get(id));
        let text = match status {
            DisplayStatus::AwaitingInput => {
                if self.question_resolved.contains(&chat.id) {
                    return None;
                }
                &self
                    .question_panels
                    .get(&chat.id)?
                    .current_question()?
                    .prompt
            }
            DisplayStatus::Running if current => {
                return detail_text(&chat.title, &self.current_tool_title()?);
            }
            DisplayStatus::Aborted if current => {
                let msg = last().filter(|msg| msg.role == "error")?;
                msg.blocks.full_text.trim_start_matches("⚠ ")
            }
            DisplayStatus::Idle => {
                if current {
                    last()
                        .filter(|msg| msg.role == "assistant")
                        .map(|msg| msg.blocks.full_text.as_str())
                        .unwrap_or(&chat.last_message_preview)
                } else {
                    &chat.last_message_preview
                }
            }
            _ => return None,
        };
        detail_text(&chat.title, text)
    }

    pub(super) fn chat_summary_hover(
        &mut self,
        chat_id: String,
        anchor_y: f32,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        if !hovered && self.summary_hover.defer_leave(&chat_id, now) {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(180))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.summary_hover.pending_leave == Some(now) {
                        this.summary_hover.pending_leave = None;
                        this.summary_hover
                            .hover(chat_id, anchor_y, false, Instant::now());
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        if let Some(delay) = self
            .summary_hover
            .hover(chat_id.clone(), anchor_y, hovered, now)
        {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |this, cx| {
                    if this
                        .summary_hover
                        .ripen(&chat_id, now, anchor_y, Instant::now())
                    {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn chat_summary_press(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        self.summary_hover.press(chat_id, Instant::now());
        self.projects.folder_card = None;
        cx.notify();
    }

    pub(super) fn render_session_summary_card(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reduced = self.reduced();
        let look = self.summary_hover.phase(Instant::now(), reduced)?;
        if look.moving {
            window.request_animation_frame();
        }
        let chat = self.state.chats.get(&look.chat_id)?;
        let status = keel_proto::display_status(chat.status, chat.last_seen_at, AppState::now_ms());
        let title = if chat.title.trim().is_empty() {
            "New chat"
        } else {
            chat.title.trim()
        };
        let diff = self
            .state
            .diffs
            .get(&chat.checkout_id)
            .filter(|_| !chat.checkout_id.is_empty());
        let id = chat.id.clone();
        let peek_offset = if self.state.ui_settings.sidebar_collapsed && self.sidebar_peek {
            8.
        } else {
            0.
        };
        let target_x = px(self.state.sidebar_width() + peek_offset) + zpx(8. + look.dx);
        let target_y = px(look.anchor_y) + zpx(look.dy);
        let body = div()
            .flex()
            .flex_col()
            .gap(zpx(10.))
            .opacity(look.content_opacity)
            .mt(zpx(look.content_dy))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .text_size(zpx(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .line_height(zpx(19.))
                            .line_clamp(3)
                            .overflow_hidden()
                            .child(title.to_owned()),
                    )
                    .children(self.preview_detail(chat, status).map(|text| {
                        div()
                            .text_size(zpx(13.))
                            .text_color(c(t.text_muted))
                            .line_height(zpx(18.))
                            .line_clamp(2)
                            .overflow_hidden()
                            .child(text)
                    })),
            )
            .children(git_line(chat.branch.trim(), diff, t))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(zpx(6.))
                    .text_size(zpx(12.))
                    .line_height(zpx(16.))
                    .text_color(c(t.text_faint))
                    .children(super::sidebar::session_indicator(
                        status,
                        &format!("preview-{id}"),
                        t,
                        reduced,
                    ))
                    .child(div().flex_1().child(status_label(status)))
                    .when(chat.last_message_at > 0, |d| {
                        d.child(time_ago_str(chat.last_message_at))
                    }),
            );
        let mut shadow = crate::style::elevation_raised(t);
        shadow.extend(crate::style::elevation_control(t));
        let card = hover_card_surface(t)
            .shadow(shadow)
            .id("session-summary-popover")
            .occlude()
            .rounded(zpx(12.))
            .w(zpx(SUMMARY_CARD_WIDTH))
            .px(zpx(16.))
            .py(zpx(14.))
            .opacity(look.opacity)
            .overflow_hidden()
            .child(body)
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over {
                    this.summary_hover.card_enter();
                } else {
                    this.summary_hover.over_card = false;
                    if this.summary_hover.hovered.is_some() {
                        return;
                    }
                    this.chat_summary_hover(id.clone(), 0., false, cx);
                }
            }));
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(point(target_x, target_y))
                    .snap_to_window_with_margin(zpx(8.))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_skip_duplicates_and_empty_fallbacks() {
        assert_eq!(detail_text("Title", " Title "), None);
        assert_eq!(detail_text("Title…", "Title expanded"), None);
        assert_eq!(detail_text("Title", "turn aborted"), None);
        assert_eq!(detail_text("Title", "  "), None);
        assert_eq!(
            detail_text("Title", "Use\nmaster?").as_deref(),
            Some("Use master?")
        );
    }

    #[test]
    fn zero_delta_clears_and_status_is_literal() {
        let mut diff = DiffItem {
            checkout_id: "repo".into(),
            additions: 4,
            deletions: 0,
            files: 0,
        };
        assert!(changed(&diff));
        diff.additions = 0;
        assert!(!changed(&diff));
        assert_eq!(status_label(DisplayStatus::Idle), "Idle");
        assert_eq!(status_label(DisplayStatus::Unknown), "Status unknown");
    }

    #[test]
    fn crossing_to_card_cancels_leave_and_escape_dismisses() {
        let mut hover = SessionSummaryHover::default();
        let now = Instant::now();
        hover.hover("a".into(), 24., true, now);
        assert!(hover.ripen("a", now, 24., now + SUMMARY_HOVER_DELAY));
        assert!(hover.defer_leave("a", now + SUMMARY_HOVER_DELAY));
        hover.card_enter();
        assert!(hover.pending_leave.is_none());
        assert!(hover.dismiss());
        assert!(hover.phase(now, false).is_none());
        assert!(!hover.dismiss());
    }

    #[test]
    fn time_ago_formatting() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;

        assert_eq!(time_ago_str(now), "just now");
        assert_eq!(time_ago_str(now - 120_000), "2m ago");
        assert_eq!(time_ago_str(now - 7_200_000), "2h ago");
        assert_eq!(time_ago_str(now - 172_800_000), "2d ago");
    }

    #[test]
    fn hover_delay_and_ripen_entrance() {
        let mut hover = SessionSummaryHover::default();
        let t0 = Instant::now();

        // 1. Cold hover asks for delay
        let delay = hover.hover("chat-1".into(), 100.0, true, t0);
        assert_eq!(delay, Some(SUMMARY_HOVER_DELAY));

        // 2. Before delay expires, not ripe
        assert!(!hover.ripen("chat-1", t0, 100.0, t0 + Duration::from_millis(100)));

        // 3. Delay expires: ripe!
        let t_ripe = t0 + SUMMARY_HOVER_DELAY;
        assert!(hover.ripen("chat-1", t0, 100.0, t_ripe));

        // 4. At start of entrance: opacity 0, dx -4px, dy -3px
        let look0 = hover.phase(t_ripe, false).expect("look present");
        assert_eq!(look0.chat_id, "chat-1");
        assert_eq!(look0.opacity, 0.0);
        assert_eq!(look0.dx, -4.0);
        assert_eq!(look0.dy, -3.0);
        assert!(look0.moving);

        // 5. Midway: moving, opacity increasing
        let look_mid = hover
            .phase(t_ripe + Duration::from_millis(80), false)
            .expect("look present");
        assert!(look_mid.opacity > 0.0 && look_mid.opacity < 1.0);
        assert!(look_mid.dx > -4.0 && look_mid.dx < 0.0);
        assert!(look_mid.moving);

        // 6. Finished entrance: opacity 1, dx 0, dy 0, settled
        let look_end = hover
            .phase(t_ripe + Duration::from_millis(170), false)
            .expect("look present");
        assert_eq!(look_end.opacity, 1.0);
        assert_eq!(look_end.dx, 0.0);
        assert_eq!(look_end.dy, 0.0);
        assert!(!look_end.moving);
    }

    #[test]
    fn warm_hover_content_transition_and_rail_glide() {
        let mut hover = SessionSummaryHover::default();
        let t0 = Instant::now();

        // 1. Show chat-1 at y = 100.0
        hover.hover("chat-1".into(), 100.0, true, t0);
        hover.ripen("chat-1", t0, 100.0, t0 + SUMMARY_HOVER_DELAY);

        // Settle entrance
        hover.phase(t0 + SUMMARY_HOVER_DELAY + Duration::from_millis(200), false);

        // 2. Switch to chat-2 at y = 150.0 within warm window
        let t_switch = t0 + SUMMARY_HOVER_DELAY + Duration::from_millis(250);
        let delay = hover.hover("chat-2".into(), 150.0, true, t_switch);
        assert_eq!(delay, None);

        // 3. At start of transition:
        let look0 = hover.phase(t_switch, false).expect("chat-2 active");
        assert_eq!(look0.chat_id, "chat-2");
        assert_eq!(look0.anchor_y, 100.0); // starts from previous y
        assert_eq!(look0.content_opacity, 0.0);
        assert_eq!(look0.content_dy, -4.0); // parallax nudge opposite to downward travel
        assert!(look0.moving);

        // 4. Midway (70ms into 140ms switch):
        let look_mid = hover
            .phase(t_switch + Duration::from_millis(70), false)
            .expect("chat-2 mid");
        assert!(look_mid.anchor_y > 100.0 && look_mid.anchor_y < 150.0);
        assert!(look_mid.content_opacity > 0.0 && look_mid.content_opacity <= 1.0);
        assert!(look_mid.content_dy > -4.0 && look_mid.content_dy <= 0.0);
        assert!(look_mid.moving);

        // 5. Settled at 150ms:
        let look_end = hover
            .phase(t_switch + Duration::from_millis(150), false)
            .expect("chat-2 settled");
        assert_eq!(look_end.anchor_y, 150.0);
        assert_eq!(look_end.content_opacity, 1.0);
        assert_eq!(look_end.content_dy, 0.0);
        assert!(!look_end.moving);
    }

    #[test]
    fn interruptible_rapid_session_switch() {
        let mut hover = SessionSummaryHover::default();
        let t0 = Instant::now();

        hover.hover("chat-1".into(), 100.0, true, t0);
        hover.ripen("chat-1", t0, 100.0, t0 + SUMMARY_HOVER_DELAY);
        let t_ripe = t0 + SUMMARY_HOVER_DELAY + Duration::from_millis(200);

        // Switch to chat-2 at y = 200.0
        hover.hover("chat-2".into(), 200.0, true, t_ripe);

        // 50ms in, rapidly switch to chat-3 at y = 50.0
        let t_rapid = t_ripe + Duration::from_millis(50);
        hover.hover("chat-3".into(), 50.0, true, t_rapid);

        // The new transition starts smoothly from intermediate y, not 100 or 200
        let look = hover.phase(t_rapid, false).expect("chat-3 active");
        assert_eq!(look.chat_id, "chat-3");
        assert!(look.anchor_y > 100.0 && look.anchor_y < 200.0);
        assert!(look.moving);
    }

    #[test]
    fn exit_motion_retraction_and_fade() {
        let mut hover = SessionSummaryHover::default();
        let t0 = Instant::now();

        // Show chat-1
        hover.hover("chat-1".into(), 100.0, true, t0);
        hover.ripen("chat-1", t0, 100.0, t0 + SUMMARY_HOVER_DELAY);

        // Pointer leaves
        let t_leave = t0 + SUMMARY_HOVER_DELAY + Duration::from_millis(200);
        hover.hover("chat-1".into(), 100.0, false, t_leave);

        // Exit plays: opacity 1 -> 0, dx 0 -> -4px
        let look_mid = hover
            .phase(t_leave + Duration::from_millis(60), false)
            .expect("leaving look");
        assert!(look_mid.opacity < 1.0 && look_mid.opacity > 0.0);
        assert!(look_mid.dx < 0.0 && look_mid.dx >= -4.0);
        assert!(look_mid.moving);

        // Exit finishes: None
        assert!(
            hover
                .phase(t_leave + Duration::from_millis(130), false)
                .is_none()
        );
    }

    #[test]
    fn press_immediate_exit_and_suppression() {
        let mut hover = SessionSummaryHover::default();
        let t0 = Instant::now();

        hover.hover("chat-1".into(), 100.0, true, t0);
        hover.ripen("chat-1", t0, 100.0, t0 + SUMMARY_HOVER_DELAY);

        // Click on row
        let t_press = t0 + SUMMARY_HOVER_DELAY + Duration::from_millis(50);
        hover.press("chat-1", t_press);

        // Plays exit
        let look = hover
            .phase(t_press + Duration::from_millis(40), false)
            .expect("leaving");
        assert_eq!(look.chat_id, "chat-1");

        // Hovering while suppressed returns None
        assert_eq!(
            hover.hover(
                "chat-1".into(),
                100.0,
                true,
                t_press + Duration::from_millis(50)
            ),
            None
        );
    }

    #[test]
    fn reduced_motion_instant_cut() {
        let mut hover = SessionSummaryHover::default();
        let t0 = Instant::now();

        hover.hover("chat-1".into(), 100.0, true, t0);
        hover.ripen("chat-1", t0, 100.0, t0 + SUMMARY_HOVER_DELAY);

        // Under reduced motion: instant cut, no movement
        let look = hover.phase(t0 + SUMMARY_HOVER_DELAY, true).expect("look");
        assert_eq!(look.opacity, 1.0);
        assert_eq!(look.dx, 0.0);
        assert!(!look.moving);

        // Pointer leaves: instant cut, is_none() at once
        hover.hover(
            "chat-1".into(),
            100.0,
            false,
            t0 + SUMMARY_HOVER_DELAY + Duration::from_millis(10),
        );
        assert!(
            hover
                .phase(t0 + SUMMARY_HOVER_DELAY + Duration::from_millis(10), true)
                .is_none()
        );
    }
}
