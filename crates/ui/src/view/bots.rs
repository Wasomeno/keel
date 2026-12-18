//! Keel Bots UI: a messaging inbox (pinned lab chat, then coworker threads), the DM
//! header and empty thread, the built-in Dr. Keelee creator, and the split-studio Bot
//! Customizer modal (name, color, attire, eyes, hair, mustache, size).

use crate::view::tooltip::TooltipExt;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt as _, AnyElement, ClickEvent, Context, ElementId, Entity, IntoElement,
    ScrollHandle, SpringAnimation, SpringConfig, Window, div, prelude::*, px, relative,
};
use gpui_base::input::InputState;
use keel_proto::bots::{
    self, Bot, BotAppearance, BotColor,
    BotsStore, DR_KEELEE_ID, InkBeard, InkCollar, InkEyes, InkFace, InkGlasses, InkHair,
    InkMouth, InkNose, InkPortrait, InkTone,
};
use keel_proto::{ChatStatus, DisplayStatus};
use keel_theme::Tokens;

use super::sidebar::{filled_button, text_button};
use super::{KeelWindow, drag_region, icon_button, menu_action, menu_separator, sidebar_menu_at};
use crate::teammate_avatar::{BotMood, render_bot_avatar, render_bot_stage};
use crate::hover_fade::{Fade, HoverFadeExt, reveal_on_hover};
use crate::icons::Icon;
use crate::style::{KeelStyled, c, r_md, r_xl, zpx};

const DM_DIVIDER_Y: f32 = 54.;
const DM_AVATAR_SIZE: f32 = 52.;
const DM_NAME_GAP: f32 = 4.;
const DM_NAME_HEIGHT: f32 = 17.;
const TEAM_AVATAR_TINT: f32 = 0.12;

// Leave room for the shoulders at the narrow lower edge of a circular frame.
fn framed_avatar_size(diameter: f32, custom_image: bool) -> f32 {
    if custom_image {
        diameter
    } else {
        (diameter * 0.70).round()
    }
}

/// Include the part of the portrait and name below the divider when reserving space.
pub(super) fn dm_header_height() -> gpui::Pixels {
    zpx(DM_DIVIDER_Y + DM_AVATAR_SIZE * 0.5 + DM_NAME_GAP + DM_NAME_HEIGHT)
}

/// Filter tabs on the Bots directory page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BotStatusFilter {
    #[default]
    All,
    Active,
    Ready,
}

/// Which visual model a bot uses in the Customizer modal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BotModelMode {
    #[default]
    Ink,
    CustomMedia,
}

const MODE_SWAP_DURATION: std::time::Duration = std::time::Duration::from_millis(200);
/// Subtle horizontal glide inside `left_stage` (strictly < 8px clearance around 188px squircle).
const STAGE_SWAP_TRAVEL: f32 = 6.;
const BODY_SWAP_TRAVEL: f32 = 10.;
/// Critically damped spring (ζ = 1) matching `PILL_SPRING` and `MODE_SWAP_DURATION` (~200ms settle,
/// zero bounce) so container resize, segmented pill, and crossfade move as one system.
const BODY_HEIGHT_SPRING: SpringConfig = SpringConfig::new(1400., 74.8, 1.);

impl BotModelMode {
    fn mix_value(self) -> f32 {
        match self {
            Self::Ink => 0.0,
            Self::CustomMedia => 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SwapFrame {
    in_opacity: f32,
    in_stage_x: f32,
    in_body_x: f32,
    out_opacity: f32,
    out_stage_x: f32,
    out_body_x: f32,
    /// Smooth `0.0..=1.0` Ink presence (drives footer collapse & badge crossfade).
    ink_presence: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BotModeSwap {
    prev: Option<BotModelMode>,
    at: Option<std::time::Instant>,
    from_mix: f32,
    to_mix: f32,
    duration: std::time::Duration,
}

impl Default for BotModeSwap {
    fn default() -> Self {
        Self {
            prev: None,
            at: None,
            from_mix: 0.,
            to_mix: 0.,
            duration: MODE_SWAP_DURATION,
        }
    }
}

impl BotModeSwap {
    fn current_mix(
        &self,
        active_mode: BotModelMode,
        now: std::time::Instant,
        reduced: bool,
    ) -> f32 {
        let rest = active_mode.mix_value();
        if reduced {
            return rest;
        }
        let Some(at) = self.at else {
            return rest;
        };
        let dur = self.duration.as_secs_f32();
        if dur <= 0. {
            return self.to_mix;
        }
        let raw = (now.saturating_duration_since(at).as_secs_f32() / dur).clamp(0., 1.);
        if raw >= 1. {
            return self.to_mix;
        }
        let e = crate::motion::ease_out_strong(raw);
        self.from_mix + (self.to_mix - self.from_mix) * e
    }

    fn start(
        &mut self,
        from_mode: BotModelMode,
        to_mode: BotModelMode,
        now: std::time::Instant,
        reduced: bool,
    ) {
        if from_mode == to_mode {
            return;
        }
        let target = to_mode.mix_value();
        if reduced {
            self.prev = None;
            self.at = None;
            self.from_mix = target;
            self.to_mix = target;
            return;
        }
        let cur = self.current_mix(from_mode, now, false);
        let dist = (target - cur).abs().clamp(0.05, 1.0);
        self.prev = Some(from_mode);
        self.from_mix = cur;
        self.to_mix = target;
        self.duration = MODE_SWAP_DURATION
            .mul_f32(dist)
            .max(std::time::Duration::from_millis(1));
        self.at = Some(now);
    }

    fn frame(
        &self,
        active_mode: BotModelMode,
        now: std::time::Instant,
        reduced: bool,
    ) -> Option<(BotModelMode, SwapFrame)> {
        if reduced {
            return None;
        }
        let prev = self.prev?;
        let at = self.at?;
        if now.saturating_duration_since(at) >= self.duration {
            return None;
        }
        let mix = self.current_mix(active_mode, now, false);
        let ink_opacity = (1.0 - mix).clamp(0., 1.);
        let media_opacity = mix.clamp(0., 1.);
        let (in_opacity, out_opacity, in_stage_x, out_stage_x, in_body_x, out_body_x) =
            match active_mode {
                BotModelMode::CustomMedia => (
                    media_opacity,
                    ink_opacity,
                    STAGE_SWAP_TRAVEL * (1.0 - mix),
                    -STAGE_SWAP_TRAVEL * mix,
                    BODY_SWAP_TRAVEL * (1.0 - mix),
                    -BODY_SWAP_TRAVEL * mix,
                ),
                BotModelMode::Ink => (
                    ink_opacity,
                    media_opacity,
                    -STAGE_SWAP_TRAVEL * mix,
                    STAGE_SWAP_TRAVEL * (1.0 - mix),
                    -BODY_SWAP_TRAVEL * mix,
                    BODY_SWAP_TRAVEL * (1.0 - mix),
                ),
            };
        Some((
            prev,
            SwapFrame {
                in_opacity,
                in_stage_x,
                in_body_x,
                out_opacity,
                out_stage_x,
                out_body_x,
                ink_presence: ink_opacity,
            },
        ))
    }
}

#[derive(Clone, Default)]
pub(super) struct StudioHeightCache {
    pub(super) ink_h: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    pub(super) media_h: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    pub(super) left_pills_h: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    pub(super) left_name_h: std::rc::Rc<std::cell::Cell<Option<f32>>>,
}

/// Active state for the Bot Customization modal.
pub(super) struct CustomizeDraft {
    pub(super) bot_id: String,
    pub(super) builtin: bool,
    pub(super) tagline: String,
    pub(super) name_input: Entity<InputState>,
    pub(super) appearance: BotAppearance,
    pub(super) mode: BotModelMode,
    pub(super) avatar: Option<String>,
    pub(super) avatar_error: Option<String>,
    pub(super) importing_avatar: bool,
    pub(super) mode_swap: BotModeSwap,
    pub(super) studio_h: StudioHeightCache,
    pub(super) stage_gen: u64,
    pub(super) pop_at: Option<std::time::Instant>,
    pub(super) rand_seed: u64,
}

pub(super) const BOTS_LIST_WIDTH: f32 = 304.;

/// Window-local state for Keel Bots.
pub(super) struct BotsUi {
    data_dir: PathBuf,
    pub(super) store: BotsStore,
    /// Shared chat -> participating teammate IDs and pending approval state.
    pub(super) active: HashMap<String, Vec<(String, bool)>>,
    pub(super) selected_bot: Option<String>,
    pub(super) right_pane_gen: u64,
    pub(super) page_scroll: ScrollHandle,
    pub(super) filter: BotStatusFilter,
    pub(super) filter_gen: u64,
    pub(super) filter_at: Option<std::time::Instant>,
    pub(super) card_menu_bot: Option<String>,
    pub(super) card_menu_owner: Option<String>,
    pub(super) customize: Option<CustomizeDraft>,
    pub(super) customize_open: bool,
    pub(super) customize_leaving: Option<u64>,
    pub(super) customize_gen: u64,
    pub(super) show_header_menu: bool,
    pub(super) confirming_delete: Option<String>,
    pub(super) delete_gen: u64,
    pub(super) delete_leaving: Option<(u64, String)>,
    pub(super) info_bot: Option<String>,
    pub(super) info_gen: u64,
    pub(super) info_leaving: Option<(u64, String)>,
    info_instructions: bool,
    info_activity: bool,
    recent_notes: Option<Result<Vec<String>, String>>,
    pub(super) info_scroll: ScrollHandle,
    pub(super) info_copied_at: Option<std::time::Instant>,
    /// Per-bot presence fade: 1 while `DisplayStatus::Running`, eases to 0
    /// over [`crate::motion::BASE`] when the run ends. Idle bots have no entry.
    presence: HashMap<String, Fade>,
}

impl BotsUi {
    pub(super) fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(bots::FILE);
        let store = std::fs::read_to_string(&path)
            .map(|text| BotsStore::parse(&text))
            .unwrap_or_default();
        Self {
            data_dir: data_dir.to_path_buf(),
            store,
            active: HashMap::new(),
            selected_bot: None,
            right_pane_gen: 0,
            page_scroll: ScrollHandle::new(),
            filter: BotStatusFilter::All,
            filter_gen: 0,
            filter_at: None,
            card_menu_bot: None,
            card_menu_owner: None,
            customize: None,
            customize_open: false,
            customize_leaving: None,
            customize_gen: 0,
            show_header_menu: false,
            confirming_delete: None,
            delete_gen: 0,
            delete_leaving: None,
            info_bot: None,
            info_gen: 0,
            info_leaving: None,
            info_instructions: false,
            info_activity: false,
            recent_notes: None,
            info_scroll: ScrollHandle::new(),
            info_copied_at: None,
            presence: HashMap::new(),
        }
    }

    pub(super) fn update_from_view(&mut self, view: &serde_json::Value) {
        if let Ok(mut parsed) = serde_json::from_value::<BotsStore>(view.clone()) {
            parsed.ensure_dr_keelee();
            self.store = parsed;
        }
    }

    pub(super) fn save_local_fallback(&self) {
        let path = self.data_dir.join(bots::FILE);
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, self.store.to_json())
            .and_then(|()| std::fs::rename(&tmp, &path))
            .is_err()
        {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// Shuffle features while keeping the selected tone.
fn shuffle_ink(seed: u64, tone: InkTone) -> InkPortrait {
    fn pick<T: Copy>(options: &[T], seed: u64, lane: u64) -> T {
        let mut value = seed.wrapping_add(lane.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        options[((value ^ (value >> 31)) % options.len() as u64) as usize]
    }
    InkPortrait {
        face: pick(InkFace::ALL, seed, 1),
        hair: pick(InkHair::ALL, seed, 2),
        eyes: pick(InkEyes::ALL, seed, 3),
        glasses: pick(InkGlasses::ALL, seed, 4),
        beard: pick(InkBeard::ALL, seed, 5),
        nose: pick(InkNose::ALL, seed, 6),
        mouth: pick(InkMouth::ALL, seed, 7),
        collar: pick(InkCollar::ALL, seed, 8),
        tone,
    }
}

#[allow(clippy::too_many_arguments)]
fn ink_row<T: Copy + PartialEq + 'static>(
    title: &'static str,
    options: &[T],
    label_of: fn(T) -> &'static str,
    current: T,
    apply: fn(&mut InkPortrait, T),
    interactive: bool,
    t: Tokens,
    cx: &mut Context<KeelWindow>,
) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .child(
            div()
                .w(zpx(56.))
                .h(zpx(25.))
                .flex_none()
                .flex()
                .items_center()
                .t_caption()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text_muted))
                .child(title),
        )
        .child(
            div()
                .id(ElementId::Name(format!("ink-portrait-{title}-{interactive}").into()))
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .when(interactive, |d| d.role(gpui::Role::ListBox).aria_label(title))
                .children(options.iter().copied().map(|value| {
                    let label = label_of(value);
                    let selected = value == current;
                    div()
                        .id(ElementId::Name(format!("ink-portrait-{title}-{label}-{interactive}").into()))
                        .h(zpx(25.))
                        .px_2()
                        .rounded(r_md())
                        .flex_none()
                        .flex()
                        .items_center()
                        .t_caption()
                        .whitespace_nowrap()
                        .text_color(c(if selected { t.text } else { t.text_muted }))
                        .when(selected, |d| {
                            d.bg(c(t.selected)).font_weight(gpui::FontWeight::MEDIUM)
                        })
                        .when(interactive, |d| {
                            d.role(gpui::Role::ListBoxOption)
                                .aria_label(label)
                                .aria_selected(selected)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |style| {
                                    style.shadow(super::controls::settings_focus_outline(t))
                                })
                                .cursor_pointer()
                                .when(!selected, |d| d.hover_fade(c(t.hover), None))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if let Some(d) = &mut this.bots.customize
                                        && d.mode == BotModelMode::Ink
                                    {
                                        apply(&mut d.appearance.portrait, value);
                                        cx.notify();
                                    }
                                }))
                        })
                        .child(label)
                })),
        )
}

fn render_ink_controls(
    portrait: InkPortrait,
    interactive: bool,
    t: Tokens,
    cx: &mut Context<KeelWindow>,
) -> gpui::Div {
    macro_rules! row {
        ($label:literal, $value:ident, $trait:ident) => {
            ink_row(
                $label, $value::ALL, $value::label, portrait.$trait,
                |p, v| p.$trait = v, interactive, t, cx,
            )
        };
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(row!("Face", InkFace, face))
        .child(row!("Hair", InkHair, hair))
        .child(row!("Eyes", InkEyes, eyes))
        .child(row!("Glasses", InkGlasses, glasses))
        .child(row!("Beard", InkBeard, beard))
        .child(row!("Nose", InkNose, nose))
        .child(row!("Mouth", InkMouth, mouth))
        .child(row!("Collar", InkCollar, collar))
        .child(row!("Tone", InkTone, tone))
}

fn input_value(input: &Entity<InputState>, cx: &Context<KeelWindow>) -> String {
    input.read(cx).value().to_string()
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

fn format_bot_created_at(created_at: u64, builtin: bool) -> String {
    if builtin {
        return "Built-in".to_string();
    }
    if created_at == 0 {
        return "Unknown".to_string();
    }
    let secs = if created_at > 10_000_000_000 {
        (created_at / 1000) as libc::time_t
    } else {
        created_at as libc::time_t
    };
    #[cfg(unix)]
    {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let res = unsafe { libc::localtime_r(&secs, &mut tm) };
        if !res.is_null() {
            return format!(
                "{} {}, {} · {}",
                MONTHS.get(tm.tm_mon as usize).copied().unwrap_or("Jan"),
                tm.tm_mday,
                1900 + tm.tm_year,
                clock_label(&tm)
            );
        }
    }
    format!("{secs}")
}

/// Compact messaging-app timestamp: `now`, `12m`, `3h`, `Yesterday`,
/// `Mon`, or a short date once the message is more than a week old.
fn format_bot_room_time(last_message_at: i64) -> String {
    if last_message_at <= 0 {
        return String::new();
    }
    let now_ms = crate::state::AppState::now_ms();
    let then_ms = if last_message_at > 10_000_000_000 {
        last_message_at
    } else {
        last_message_at.saturating_mul(1000)
    };
    let delta = now_ms.saturating_sub(then_ms);
    if delta < 60_000 {
        return "now".to_string();
    }
    if delta < 3_600_000 {
        return format!("{}m", delta / 60_000);
    }
    if delta < 86_400_000 {
        return format!("{}h", delta / 3_600_000);
    }
    #[cfg(unix)]
    {
        let secs = (then_ms / 1000) as libc::time_t;
        let now_secs = (now_ms / 1000) as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let mut now_tm: libc::tm = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            !libc::localtime_r(&secs, &mut tm).is_null()
                && !libc::localtime_r(&now_secs, &mut now_tm).is_null()
        };
        if ok {
            let month = MONTHS.get(tm.tm_mon as usize).copied().unwrap_or("Jan");
            if tm.tm_year == now_tm.tm_year && tm.tm_yday == now_tm.tm_yday {
                return clock_label(&tm);
            }
            let days = now_tm.tm_yday - tm.tm_yday;
            if tm.tm_year == now_tm.tm_year {
                if days == 1 {
                    return "Yesterday".to_string();
                }
                if (2..7).contains(&days) {
                    return WEEKDAYS
                        .get(tm.tm_wday as usize)
                        .copied()
                        .unwrap_or("")
                        .to_string();
                }
                return format!("{month} {}", tm.tm_mday);
            }
            return format!("{month} {}, {}", tm.tm_mday, 1900 + tm.tm_year);
        }
    }
    format!("{}d", delta / 86_400_000)
}

#[cfg(unix)]
fn clock_label(tm: &libc::tm) -> String {
    let h24 = tm.tm_hour;
    let ampm = if h24 >= 12 { "PM" } else { "AM" };
    let h12 = match h24 % 12 {
        0 => 12,
        h => h,
    };
    format!("{h12}:{:02} {ampm}", tm.tm_min)
}

/// First visible line of Markdown, using the sidebar's plain-text styling.
pub(super) fn bot_preview_line(text: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser, TagEnd};

    let mut line = String::new();
    for event in Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Text(text) | Event::Code(text) => line.push_str(&text),
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::CodeBlock,
            ) if !line.trim().is_empty() => break,
            _ => {}
        }
    }
    let line = line.lines().map(str::trim).find(|line| !line.is_empty());
    let Some(line) = line else {
        return String::new();
    };
    let mut out: String = line.chars().take(120).collect();
    // The engine clips the raw registry preview at 80 chars without an ellipsis.
    if text.chars().nth(79).is_some() && !out.ends_with('…') {
        out.push('…');
    }
    out
}

fn bot_room_rank(status: DisplayStatus) -> u8 {
    match status {
        DisplayStatus::AwaitingInput => 0,
        DisplayStatus::Running => 1,
        DisplayStatus::Aborted => 2,
        _ => 3,
    }
}

impl KeelWindow {
    /// The bot owning the currently open chat, if the active chat is a bot DM.
    pub(super) fn active_bot(&self) -> Option<&Bot> {
        let chat_id = self.current_chat.as_deref()?;
        self.bots.store.by_chat_id(chat_id)
    }

    /// The bot actively running on the current turn — either the Bot DM owner,
    /// the latest assistant turn's `bot_id`, or a tagged `@Bot` awaiting its
    /// first assistant message.
    pub(super) fn active_run_bot(&self) -> Option<&Bot> {
        if let Some(bot) = self.active_bot() {
            return Some(bot);
        }
        if self.active_status() != Some(ChatStatus::Running) {
            return None;
        }
        if let Some(runs) = self.current_chat.as_ref().and_then(|id| self.bots.active.get(id)) {
            let pending = self.current_chat.as_ref()
                .and_then(|id| self.pending_target_bots.get(id))
                .and_then(|ids| ids.first());
            return pending.or_else(|| runs.first().map(|(id, _)| id))
                .and_then(|id| self.bots.store.by_id(id));
        }
        let last_turn_entry = self.msg_order.iter().rev().find_map(|id| {
            let entry = self.messages.get(id)?;
            matches!(entry.role.as_str(), "user" | "assistant").then_some(entry)
        });
        match last_turn_entry {
            Some(entry) if entry.role == "assistant" => self
                .current_chat
                .as_deref()
                .and_then(|chat_id| self.pending_target_bots.get(chat_id))
                .and_then(|list| list.first())
                .map(String::as_str)
                .or(entry.bot_id.as_deref())
                .and_then(|id| self.bots.store.by_id(id)),
            _ => self
                .current_chat
                .as_deref()
                .and_then(|chat_id| self.pending_target_bots.get(chat_id))
                .and_then(|list| list.first())
                .and_then(|bot_id| self.bots.store.by_id(bot_id)),
        }
    }

    /// All shared-chat bots still waiting to emit their first reply on this turn
    /// (for parallel `@Scout @Folio` multi-bot typing loaders).
    pub(super) fn waiting_run_bots(&self) -> Vec<Bot> {
        if self.active_bot().is_some() || self.active_status() != Some(ChatStatus::Running) {
            return Vec::new();
        }
        self.current_chat
            .as_deref()
            .and_then(|chat_id| self.pending_target_bots.get(chat_id))
            .map(|list| {
                list.iter()
                    .filter_map(|id| self.bots.store.by_id(id).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A question in either a DM or a shared chat takes priority over activity.
    pub(super) fn bot_display_status(&self, bot: &Bot) -> DisplayStatus {
        let dm = self.dm_status(bot);
        let mut running = false;
        for (chat_id, runs) in &self.bots.active {
            if !self.state.chats.get(chat_id).is_some_and(|chat| !chat.tombstoned
                && matches!(chat.status, ChatStatus::Running | ChatStatus::AwaitingInput)) {
                continue;
            }
            for (id, waiting) in runs {
                if id == &bot.id {
                    if *waiting {
                        return DisplayStatus::AwaitingInput;
                    }
                    running = true;
                }
            }
        }
        if running && dm != DisplayStatus::AwaitingInput { DisplayStatus::Running } else { dm }
    }

    fn dm_status(&self, bot: &Bot) -> DisplayStatus {
        let Some(cid) = bot.chat_id.as_deref() else {
            return DisplayStatus::Idle;
        };
        let Some(chat) = self.state.chats.get(cid) else {
            return DisplayStatus::Idle;
        };
        if chat.tombstoned {
            return DisplayStatus::Idle;
        }
        keel_proto::display_status(
            chat.status,
            chat.last_seen_at,
            crate::state::AppState::now_ms(),
        )
    }

    /// The room row's second line: latest message, else the bot's promise.
    fn bot_room_preview(&self, bot: &Bot) -> String {
        if let Some(chat) = bot
            .chat_id
            .as_deref()
            .and_then(|id| self.state.chats.get(id))
        {
            let preview = bot_preview_line(&chat.last_message_preview);
            if !preview.is_empty() {
                return preview;
            }
        }
        if bot.is_creator() {
            return "Tell Dr. Keelee what kind of teammate you need."
                .to_string();
        }
        if !bot.tagline.trim().is_empty() {
            return bot.tagline.clone();
        }
        "No messages yet — say hello.".to_string()
    }

    /// Compact timestamp for the room's right rail.
    fn bot_room_time(&self, bot: &Bot) -> String {
        let at = bot
            .chat_id
            .as_deref()
            .and_then(|id| self.state.chats.get(id))
            .map(|chat| chat.last_message_at)
            .unwrap_or(0);
        if at > 0 {
            format_bot_room_time(at)
        } else if bot.is_creator() {
            "Pinned".to_string()
        } else {
            "New".to_string()
        }
    }

    /// Unread alerts for the bot's DM, matching the sidebar's badge setting.
    fn bot_unread_mark(&self, bot: &Bot, t: Tokens) -> Option<AnyElement> {
        use crate::notify::{NotifyEvent, RowBadge};
        let cid = bot.chat_id.as_deref()?;
        let badge = self
            .unread
            .row_badge(cid, self.state.ui_settings.notifications.badge)?;
        let color = match self.unread.latest(cid) {
            Some(NotifyEvent::NeedsInput) => t.warning,
            Some(NotifyEvent::Error) => t.danger,
            _ => t.accent,
        };
        Some(match badge {
            RowBadge::Dot => div()
                .size(zpx(7.))
                .flex_none()
                .rounded_full()
                .bg(c(color))
                .into_any_element(),
            RowBadge::Count(n) => div()
                .min_w(zpx(17.))
                .h(zpx(17.))
                .px(zpx(4.))
                .flex_none()
                .rounded_full()
                .bg(c(color))
                .flex()
                .items_center()
                .justify_center()
                .tabular_figures()
                .text_size(zpx(10.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text_on_accent))
                .child(n.to_string())
                .into_any_element(),
        })
    }

    /// Available width for the active conversation pane (accounting for the left Bots split list).
    pub(super) fn chat_pane_width(&self, window: &Window) -> Option<f32> {
        let pane = self.pane_width(window)?;
        let list_w = if self.main_page() == crate::view::main_route::MainPage::Bots {
            BOTS_LIST_WIDTH
        } else {
            0.
        };
        Some((pane - list_w).max(240.))
    }

    /// Open the WhatsApp-style split Bots workspace (list on left, calm empty state until picked).
    pub(super) fn open_bots_page(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.enter_main_page(crate::view::main_route::MainPage::Bots);
        self.bots.selected_bot = None;
        self.bots.show_header_menu = false;
        self.bots.card_menu_bot = None;
        self.bots.card_menu_owner = None;
        self.bots
            .page_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        cx.notify();
    }

    /// Open a bot's DM and prefill + focus the composer with a starter prompt.
    pub(super) fn open_bot_with_prompt(
        &mut self,
        bot_id: &str,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_bot(bot_id, cx);
        self.composer.update(cx, |s, cx| {
            s.set_value(&prompt, window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
            s.focus(window, cx);
        });
    }

    /// Select and open a bot's continuous 1:1 DM thread inside the Bots split workspace.
    pub(super) fn open_bot(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        let prev_selected = self.bots.selected_bot.clone();
        self.close_menus(cx);
        self.enter_main_page(crate::view::main_route::MainPage::Bots);
        if prev_selected.as_deref() != Some(bot_id) {
            self.bots.right_pane_gen = self.bots.right_pane_gen.wrapping_add(1);
        }
        self.bots.selected_bot = Some(bot_id.to_string());
        self.bots.show_header_menu = false;

        if let Some(bot) = self.bots.store.by_id(bot_id).cloned()
            && let Some(cid) = bot.chat_id
            && self
                .state
                .chats
                .get(&cid)
                .is_some_and(|c| !c.tombstoned && !c.archived)
        {
            self.state.open_or_focus_tab(&cid);
            cx.notify();
            return;
        }

        let Some(client) = self.client.clone() else {
            cx.notify();
            return;
        };
        let id = bot_id.to_string();
        let harness = self.active_harness_id().to_string();
        let model = self.active_model_id().to_string();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "bots_ensure_chat",
                    serde_json::json!({
                        "id": id,
                        "harness": harness,
                        "model": model,
                        "reset": false,
                    }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(val) = res {
                    if let Ok(bot) = serde_json::from_value::<Bot>(val["bot"].clone()) {
                        if let Some(slot) = this.bots.store.by_id_mut(&bot.id) {
                            *slot = bot;
                        }
                    }
                    if this.main_page() == crate::view::main_route::MainPage::Bots
                        && this.bots.selected_bot.as_deref() == Some(id.as_str())
                        && let Some(cid) = val["chat_id"].as_str()
                    {
                        this.state.open_or_focus_tab(cid);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Clear/reset a bot's 1:1 DM thread to a fresh conversation.
    pub(super) fn reset_bot_chat(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        self.bots.show_header_menu = false;
        let Some(client) = self.client.clone() else {
            return;
        };
        let id = bot_id.to_string();
        let harness = self.active_harness_id().to_string();
        let model = self.active_model_id().to_string();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "bots_ensure_chat",
                    serde_json::json!({
                        "id": id,
                        "harness": harness,
                        "model": model,
                        "reset": true,
                    }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(val) = res {
                    if let Ok(bot) = serde_json::from_value::<Bot>(val["bot"].clone()) {
                        if let Some(slot) = this.bots.store.by_id_mut(&bot.id) {
                            *slot = bot;
                        }
                    }
                    if (this.main_page() != crate::view::main_route::MainPage::Bots
                        || this.bots.selected_bot.as_deref() == Some(id.as_str()))
                        && let Some(cid) = val["chat_id"].as_str()
                    {
                        this.state.open_or_focus_tab(cid);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Resolved path on disk for a bot's custom image/GIF avatar, if present.
    pub(super) fn bot_avatar_path(&self, bot: &Bot) -> Option<PathBuf> {
        crate::background::bot_avatar_path(&self.state.data_dir, &bot.id, bot.avatar.as_deref())
    }

    /// Transcript theme payload for a bot (DM header, shared chat, and inline loader).
    pub(super) fn bot_chat_theme(&self, bot: &Bot) -> crate::transcript::BotChatTheme {
        crate::transcript::BotChatTheme {
            id: bot.id.clone(),
            name: bot.name.clone(),
            appearance: bot.appearance,
            avatar_path: self.bot_avatar_path(bot),
            is_creator: bot.is_creator(),
        }
    }

    /// Open the Bot Customizer modal for `bot_id` (disabled for built-in Dr. Keelee).
    pub(super) fn open_bot_customizer(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.bots.store.by_id(bot_id).cloned() else {
            return;
        };
        if bot.is_creator() {
            return;
        }
        self.close_menus(cx);
        let name_val = bot.name.clone();
        let name_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Teammate name");
            input.set_value(name_val, window, cx);
            input
        });
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(42);
        let has_avatar = self.bot_avatar_path(&bot).is_some();
        let mode = if has_avatar {
            BotModelMode::CustomMedia
        } else {
            BotModelMode::Ink
        };
        self.bots.customize = Some(CustomizeDraft {
            bot_id: bot.id,
            builtin: bot.builtin,
            tagline: bot.tagline,
            name_input,
            appearance: bot.appearance,
            mode,
            avatar: if has_avatar { bot.avatar } else { None },
            avatar_error: None,
            importing_avatar: false,
            mode_swap: BotModeSwap::default(),
            studio_h: StudioHeightCache::default(),
            stage_gen: 0,
            pop_at: Some(std::time::Instant::now()),
            rand_seed: seed,
        });
        self.bots.customize_gen = self.bots.customize_gen.wrapping_add(1);
        self.bots.customize_open = true;
        self.bots.customize_leaving = None;
        cx.notify();
    }

    /// Open a native file picker to upload a custom PNG/JPG/WebP/GIF/HEIC avatar for the draft bot.
    fn choose_bot_avatar(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a teammate image or GIF".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.import_bot_avatar_from_path(path, cx);
            });
        })
        .detach();
    }

    /// Validate and copy `path` into `{data_dir}/bots/{bot_id}/avatar/` for live preview.
    fn import_bot_avatar_from_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.bots.customize else {
            return;
        };
        let bot_id = draft.bot_id.clone();
        draft.importing_avatar = true;
        draft.avatar_error = None;
        let data_dir = self.state.data_dir.clone();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    crate::background::import_bot_avatar(&data_dir, &bot_id, &path)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let reduced = this.reduced();
                if let Some(d) = &mut this.bots.customize {
                    d.importing_avatar = false;
                    match result {
                        Ok(filename) => {
                            if d.mode != BotModelMode::CustomMedia {
                                d.mode_swap.start(
                                    d.mode,
                                    BotModelMode::CustomMedia,
                                    std::time::Instant::now(),
                                    reduced,
                                );
                                d.mode = BotModelMode::CustomMedia;
                            }
                            d.avatar = Some(filename);
                            d.avatar_error = None;
                            d.pop_at = Some(std::time::Instant::now());
                            d.stage_gen = d.stage_gen.wrapping_add(1);
                        }
                        Err(err) => {
                            d.avatar_error = Some(err.to_string());
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Close the Bot Customizer modal with snappy exit motion.
    pub(super) fn dismiss_bot_customizer(&mut self, cx: &mut Context<Self>) {
        if self.bots.customize_open {
            if let Some(draft) = &self.bots.customize {
                let saved_avatar = self
                    .bots
                    .store
                    .by_id(&draft.bot_id)
                    .and_then(|b| b.avatar.as_deref());
                crate::background::prune_bot_avatars(
                    &self.state.data_dir,
                    &draft.bot_id,
                    saved_avatar,
                );
            }
            self.bots.customize_open = false;
            let m_gen = self.bots.customize_gen;
            self.bots.customize_leaving = Some(m_gen);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::FAST + std::time::Duration::from_millis(30))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.bots.customize_leaving == Some(m_gen) {
                        this.bots.customize_leaving = None;
                        this.bots.customize = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        }
    }

    /// Persist edits from the Bot Customizer modal.
    pub(super) fn save_bot_customizer(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &self.bots.customize else {
            return;
        };
        let bot_id = draft.bot_id.clone();
        let raw_name = input_value(&draft.name_input, cx);
        let name = raw_name.trim().to_string();
        if name.is_empty() {
            return;
        }
        if self.bots.store.name_taken(&name, Some(&bot_id)) {
            self.report("Name already in use", "Choose a unique name for @mentions.");
            cx.notify();
            return;
        }
        if draft.mode == BotModelMode::CustomMedia && draft.avatar.is_none() {
            return;
        }
        let appearance = draft.appearance;
        let avatar = match draft.mode {
            BotModelMode::Ink => None,
            BotModelMode::CustomMedia => draft.avatar.clone(),
        };

        // Optimistic update so the sidebar, header, and chat bubbles reflect changes immediately.
        if let Some(bot) = self.bots.store.by_id_mut(&bot_id) {
            bot.name = name.clone();
            bot.appearance = appearance;
            bot.avatar = avatar.clone();
        }
        crate::background::prune_bot_avatars(&self.state.data_dir, &bot_id, avatar.as_deref());
        self.bots.save_local_fallback();

        if let Some(client) = self.client.clone() {
            let params = serde_json::json!({
                "id": bot_id,
                "name": name,
                "appearance": appearance,
                "avatar": avatar,
            });
            cx.spawn(async move |this, cx| {
                let res = client.call("bots_update", params).await;
                let _ = this.update(cx, |this, cx| {
                    if let Ok(val) = res
                        && let Ok(bot) = serde_json::from_value::<Bot>(val["bot"].clone())
                        && let Some(slot) = this.bots.store.by_id_mut(&bot.id)
                    {
                        *slot = bot;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.dismiss_bot_customizer(cx);
    }

    pub(super) fn ask_delete_bot(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if bot_id == DR_KEELEE_ID {
            return;
        }
        self.bots.show_header_menu = false;
        self.bots.delete_gen = self.bots.delete_gen.wrapping_add(1);
        self.bots.confirming_delete = Some(bot_id);
        self.bots.delete_leaving = None;
        cx.notify();
    }

    pub(super) fn dismiss_delete_bot(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.bots.confirming_delete.take() {
            let del_gen = self.bots.delete_gen;
            self.bots.delete_leaving = Some((del_gen, id));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::FAST + std::time::Duration::from_millis(30))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this
                        .bots
                        .delete_leaving
                        .as_ref()
                        .is_some_and(|(g, _)| *g == del_gen)
                    {
                        this.bots.delete_leaving = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        }
    }

    fn commit_delete_bot(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if bot_id == DR_KEELEE_ID {
            return;
        }
        self.dismiss_delete_bot(cx);
        let removed_chat = self
            .bots
            .store
            .by_id(&bot_id)
            .and_then(|b| b.chat_id.clone());
        self.bots.store.bots.retain(|b| b.id != bot_id);
        if self.bots.selected_bot.as_deref() == Some(bot_id.as_str()) {
            self.bots.selected_bot = None;
            self.bots.right_pane_gen = self.bots.right_pane_gen.wrapping_add(1);
        }
        if let Some(cid) = &removed_chat
            && self.current_chat.as_deref() == Some(cid.as_str())
        {
            // The shared tab transition retires this chat’s composer attachments.
            self.state.close_tab(cid);
        }
        if let Some(client) = self.client.clone() {
            cx.spawn(async move |_this, _cx| {
                let _ = client
                    .call("bots_delete", serde_json::json!({ "id": bot_id }))
                    .await;
            })
            .detach();
        }
        cx.notify();
    }

    /// Send a starter message directly into the currently active bot DM.
    pub(super) fn send_bot_starter(&mut self, text: String, cx: &mut Context<Self>) {
        if self.main_page() == crate::view::main_route::MainPage::Bots
            && let Some(selected) = self.bots.selected_bot.as_deref()
            && self.active_bot().map(|b| b.id.as_str()) != Some(selected)
        {
            return;
        }
        if let Some(chat_id) = self.current_chat.clone() {
            self.send_text(&chat_id, text, true, None, cx);
            cx.notify();
        }
    }

    /// Messaging-app contact header for an active bot DM (replaces regular workspace header).
    pub(super) fn render_bot_header(
        &mut self,
        bot: Bot,
        t: Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let in_split = self.main_page() == crate::view::main_route::MainPage::Bots;
        let left_pad = if in_split {
            f32::from(zpx(16.))
        } else {
            self.workspace_titlebar_left(14.)
        };

        // Keep the contact centered independently of the back and menu controls.
        let pane_w = self.chat_pane_width(window).unwrap_or(1100.);
        let col_w = f32::from(self.column_max()).min(pane_w);
        let right_pad = (pane_w - col_w) * 0.5 + f32::from(zpx(16.));
        let side = px(left_pad.max(right_pad)) + zpx(34.);
        let control_top = (zpx(DM_DIVIDER_Y) - zpx(26.)) * 0.5;
        let reduced = self.reduced();
        let mood = match self.bot_display_status(&bot) {
            DisplayStatus::Running => BotMood::Working,
            DisplayStatus::AwaitingInput => BotMood::Awaiting,
            _ => BotMood::Idle,
        };
        let avatar_path = self.bot_avatar_path(&bot);
        let accent = c(bot.appearance.color.accent_rgba());
        // Back the translucent tint with a solid circle to mask the divider.
        let portrait = div()
            .flex_none()
            .size(zpx(DM_AVATAR_SIZE))
            .rounded_full()
            .bg(c(t.window))
            .child(
                div()
                    .size_full()
                    .rounded_full()
                    .bg(accent.opacity(TEAM_AVATAR_TINT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(render_bot_avatar(
                        &bot.id,
                        bot.appearance,
                        avatar_path.as_deref(),
                        bot.is_creator(),
                        mood,
                        framed_avatar_size(DM_AVATAR_SIZE, avatar_path.is_some()),
                        self.clock_epoch,
                        t,
                        reduced,
                    )),
            );

        let bot_id_info = bot.id.clone();
        let bot_id_cust = bot.id.clone();
        let bot_id_reset = bot.id.clone();
        let bot_id_del = bot.id.clone();
        let is_creator = bot.is_creator();
        let menu_open = self.bots.show_header_menu;

        let more_menu = self
            .menu_phase("bot-header-menu", menu_open, cx)
            .map(|leaving| {
                let mut items: Vec<AnyElement> = vec![
                    menu_action("bot-menu-info", Icon::Info.el(zpx(14.)), false, t)
                        .child("Info")
                        .on_click(cx.listener({
                            let id = bot_id_info.clone();
                            move |this, _: &ClickEvent, _, cx| {
                                this.bots.show_header_menu = false;
                                this.open_bot_info(&id, cx);
                            }
                        }))
                        .into_any_element(),
                ];
                if !is_creator {
                    items.push(
                        menu_action("bot-menu-customize", Icon::PenLine.el(zpx(14.)), false, t)
                            .child("Customize")
                            .on_click(cx.listener({
                                let id = bot_id_cust.clone();
                                move |this, _: &ClickEvent, window, cx| {
                                    this.bots.show_header_menu = false;
                                    this.open_bot_customizer(&id, window, cx);
                                }
                            }))
                            .into_any_element(),
                    );
                }
                items.push(
                    menu_action("bot-menu-reset", Icon::Reset.el(zpx(14.)), false, t)
                        .child("Clear conversation")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.reset_bot_chat(&bot_id_reset, cx);
                        }))
                        .into_any_element(),
                );
                if !is_creator {
                    items.push(menu_separator(t).into_any_element());
                    items.push(
                        menu_action("bot-menu-delete", Icon::Trash.el(zpx(14.)), true, t)
                            .child("Remove teammate")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.ask_delete_bot(bot_id_del.clone(), cx);
                            }))
                            .into_any_element(),
                    );
                }
                let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                    this.note_menu_dismissed("bot-header-menu");
                    this.bots.show_header_menu = false;
                    cx.notify();
                });
                sidebar_menu_at(
                    "bot-header-menu",
                    t,
                    188.,
                    -164.,
                    32.,
                    leaving,
                    reduced,
                    dismiss,
                    items,
                )
            });

        div()
            .id("bot-dm-header")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(dm_header_height())
            .occlude()
            .flex()
            .flex_row()
            .bg(c(t.window))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(zpx(DM_DIVIDER_Y))
                    .bg(c(t.floating))
                    .border_b_1()
                    .border_color(c(t.border).opacity(0.72)),
            )
            .child(
                drag_region("bot-header-drag")
                    .px(side)
                    .pt(zpx(DM_DIVIDER_Y - DM_AVATAR_SIZE * 0.5))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(zpx(DM_NAME_GAP))
                    .child(portrait)
                    .child(
                        div()
                            .max_w(relative(1.))
                            .text_size(zpx(13.5))
                            .line_height(zpx(DM_NAME_HEIGHT))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .truncate()
                            .child(bot.name.clone()),
                    ),
            )
            .when(!in_split, |d| {
                d.child(
                    icon_button("bot-header-back-btn", Icon::Back, t)
                        .absolute()
                        .left(px(left_pad))
                        .top(control_top)
                        .keel_tooltip(move |_, cx| {
                            cx.new(|_| crate::view::tooltip::Tip::new("Back to Team", t))
                                .into()
                        })
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.open_bots_page(cx);
                        })),
                )
            })
            .child(
                div()
                    .absolute()
                    .top(control_top)
                    .right(px(right_pad))
                    .child(
                        icon_button("bot-header-more-btn", Icon::Ellipsis, t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                if this.menu_just_dismissed("bot-header-menu") {
                                    return;
                                }
                                this.bots.show_header_menu = !this.bots.show_header_menu;
                                cx.notify();
                            }),
                        ),
                    )
                    .children(more_menu),
            )
            .into_any_element()
    }

    /// Messaging-app empty DM welcome view shown when a bot conversation has no messages yet.
    pub(super) fn render_bot_welcome(
        &mut self,
        bot: Bot,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduced = self.reduced();
        let is_creator = bot.is_creator();
        let avatar_path = self.bot_avatar_path(&bot);
        let bot_id = bot.id.clone();

        let starters: Vec<(&'static str, &'static str)> = if is_creator {
            vec![
                (
                    "Add a PR reviewer",
                    "Create a PR reviewer teammate who catches bugs, edge cases, and overengineering. Keep reviews concise and skip formatting debates.",
                ),
                (
                    "Add a daily briefing teammate",
                    "Create a morning briefing teammate who summarizes my tasks and open threads in five concise bullets.",
                ),
                (
                    "Review my team",
                    "Review my current teammates and tell me where to improve or simplify the team.",
                ),
            ]
        } else {
            vec![
                (
                    "Say hi & check scope",
                    "hey! introduce yourself in one sentence and tell me what you're built for",
                ),
                (
                    "Start a quick task",
                    "ready to work — ask me what we're tackling first",
                ),
            ]
        };

        let card = div()
            .w(zpx(460.))
            .max_w(relative(1.0))
            .flex()
            .flex_col()
            .items_center()
            .gap_4()
                    .child(
                        div()
                            .id("bot-welcome-portrait")
                            .size(zpx(148.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!is_creator, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.opacity(0.92))
                                    .active(|s| s.opacity(0.84))
                                    .on_click(cx.listener({
                                        let id = bot_id.clone();
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.open_bot_customizer(&id, window, cx);
                                        }
                                    }))
                            })
                            .child(render_bot_stage(
                                &bot.id,
                                bot.appearance,
                                avatar_path.as_deref(),
                                is_creator,
                                BotMood::Idle,
                                144.,
                                self.clock_epoch,
                                None,
                                t,
                                reduced,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(zpx(19.))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(c(t.text))
                                    .child(bot.name.clone()),
                            )
                            .when(!bot.tagline.is_empty(), |d| {
                                d.child(
                                    div()
                                        .t_body()
                                        .text_color(c(t.text_muted))
                                        .text_center()
                                        .child(bot.tagline.clone()),
                                )
                            })
                            .when(is_creator, |d| {
                                d.child(
                                    div()
                                        .pt_0p5()
                                        .t_small()
                                        .text_color(c(t.text_faint))
                                        .text_center()
                                        .child("Tell Dr. Keelee what you’d like a new teammate to handle."),
                                )
                            }),
                    )
                    // Starter message pills.
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .justify_center()
                            .gap_2()
                            .pt_1()
                            .children(starters.into_iter().enumerate().map(|(ix, (label, prompt))| {
                                let prompt = prompt.to_string();
                                div()
                                    .id(ElementId::Name(format!("bot-starter-{ix}").into()))
                                    .px_3()
                                    .py_1p5()
                                    .rounded_full()
                                    .bg(c(t.surface))
                                    .border_1()
                                    .border_color(c(t.border))
                                    .cursor_pointer()
                                    .t_small()
                                    .text_color(c(t.text))
                                    .hover_fade(c(t.hover), Some(c(t.selected)))
                                    .child(label)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.send_bot_starter(prompt.clone(), cx);
                                    }))
                            })),
                    );

        div()
            .id("bot-welcome-stage")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(zpx(120.))
            .pt(dm_header_height() + zpx(10.))
            .px_6()
            .child(crate::motion::appear(
                card,
                ElementId::Name(format!("bot-welcome-in-{}", bot.id).into()),
                crate::motion::BASE,
                6.,
                reduced,
            ))
            .into_any_element()
    }

    /// Split-studio Bot Customizer modal: live ink or custom image/GIF stage
    /// on the left, model & trait pickers on the right.
    pub(super) fn render_bot_customize_modal(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (leaving, modal_gen) = match (self.bots.customize_open, self.bots.customize_leaving) {
            (true, _) => (false, self.bots.customize_gen),
            (false, Some(n)) => (true, n),
            _ => return None,
        };
        let draft = self.bots.customize.as_ref()?;
        let bot_id_stage = draft.bot_id.clone();
        let name_input = draft.name_input.clone();
        let appearance = draft.appearance;
        let builtin = draft.builtin;
        let tagline = draft.tagline.clone();
        let mode = draft.mode;
        let draft_avatar = draft.avatar.clone();
        let avatar_error = draft.avatar_error.clone();
        let importing_avatar = draft.importing_avatar;
        let mode_swap = draft.mode_swap;
        let studio_h = draft.studio_h.clone();
        let stage_gen = draft.stage_gen;
        let pop_at = draft.pop_at;

        name_input.update(cx, |s, _cx| {
            s.set_editor_style(super::editor_style(t));
        });

        let reduced = self.reduced();
        let now = std::time::Instant::now();
        let swap_frame = mode_swap.frame(mode, now, reduced);
        let stage_pop_at = if swap_frame.is_some() { None } else { pop_at };
        let live_name = input_value(&name_input, cx);
        let display_name = if live_name.trim().is_empty() {
            "Unnamed teammate".to_string()
        } else {
            live_name.trim().to_string()
        };
        let saved_avatar_path = crate::background::bot_avatar_path(
            &self.state.data_dir,
            &bot_id_stage,
            draft_avatar.as_deref(),
        );
        let draft_avatar_path = (mode == BotModelMode::CustomMedia)
            .then(|| saved_avatar_path.clone())
            .flatten();
        let has_media = draft_avatar_path.is_some();
        let is_gif = draft_avatar
            .as_deref()
            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".gif"));
        let can_save =
            !live_name.trim().is_empty() && (mode == BotModelMode::Ink || has_media);
        let accent = c(appearance.color.accent_rgba());

        let section_label = |label: &'static str| {
            div()
                .t_caption()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text_muted))
                .child(label)
        };

        let badge_for = |which: BotModelMode| -> Option<&'static str> {
            match which {
                BotModelMode::CustomMedia => {
                    if !has_media {
                        None
                    } else if is_gif {
                        Some("Animated GIF")
                    } else {
                        Some("Custom Image")
                    }
                }
                BotModelMode::Ink => Some("Ink portrait"),
            }
        };
        let render_left_badge = |badge: &'static str| {
            div()
                .px_2()
                .py(zpx(2.))
                .rounded_full()
                .bg(c(t.floating).opacity(0.85))
                .border_1()
                .border_color(c(t.border).opacity(0.6))
                .t_caption()
                .text_color(c(t.text_muted))
                .whitespace_nowrap()
                .child(badge)
        };

        let build_stage_for = |which: BotModelMode, interactive: bool, cx: &mut Context<Self>| {
            if which == BotModelMode::CustomMedia {
                if let Some(path) = saved_avatar_path.as_deref() {
                    let stage_el = render_bot_stage(
                        &bot_id_stage,
                        appearance,
                        Some(path),
                        builtin,
                        BotMood::Idle,
                        188.,
                        self.clock_epoch,
                        if interactive { stage_pop_at } else { None },
                        t,
                        reduced,
                    );
                    let wrap = div()
                        .id((
                            if interactive {
                                "bot-cust-media-stage"
                            } else {
                                "bot-cust-media-stage-out"
                            },
                            stage_gen as usize,
                        ))
                        .group("bot-cust-stage-hover")
                        .relative()
                        .size(zpx(188.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(stage_el);
                    if interactive {
                        wrap.cursor_pointer()
                            .active(|s| s.opacity(0.84))
                            .child(
                                div()
                                    .id("bot-cust-media-remove")
                                    .absolute()
                                    .top(zpx(6.))
                                    .right(zpx(6.))
                                    .size(zpx(24.))
                                    .rounded_full()
                                    .bg(c(t.floating).opacity(0.92))
                                    .border_1()
                                    .border_color(c(t.border).opacity(0.8))
                                    .shadow(crate::style::elevation_control(t))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(c(t.text_muted))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(c(t.text)))
                                    .hover_fade(c(t.hover), Some(c(t.selected)))
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(d) = &mut this.bots.customize {
                                            d.avatar = None;
                                            d.avatar_error = None;
                                            d.stage_gen = d.stage_gen.wrapping_add(1);
                                            cx.notify();
                                        }
                                    }))
                                    .child(Icon::Close.sized(crate::icons::IconSize::Xs)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .bottom(zpx(10.))
                                    .px_2p5()
                                    .py(zpx(4.))
                                    .rounded_full()
                                    .bg(c(t.floating).opacity(0.92))
                                    .border_1()
                                    .border_color(c(t.border).opacity(0.75))
                                    .shadow(crate::style::elevation_control(t))
                                    .t_caption()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .opacity(0.)
                                    .group_hover("bot-cust-stage-hover", |s| s.opacity(1.))
                                    .child("Replace…"),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.choose_bot_avatar(cx);
                            }))
                            .into_any_element()
                    } else {
                        wrap.into_any_element()
                    }
                } else {
                    let dropzone = div()
                        .id(if interactive {
                            "bot-cust-stage-empty-drop"
                        } else {
                            "bot-cust-stage-empty-out"
                        })
                        .size(zpx(188.))
                        .rounded(zpx(34.))
                        .bg(c(t.floating).opacity(0.75))
                        .border_1()
                        .border_color(accent.opacity(0.36))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .px_4()
                        .child(
                            div()
                                .size(zpx(40.))
                                .rounded_full()
                                .bg(accent.opacity(0.14))
                                .text_color(accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icon::Image.el(zpx(18.))),
                        )
                        .child(
                            div()
                                .t_small()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text))
                                .text_center()
                                .child(if importing_avatar {
                                    "Importing…"
                                } else {
                                    "Drop image or GIF"
                                }),
                        )
                        .child(
                            div()
                                .t_caption()
                                .text_color(c(t.text_muted))
                                .text_center()
                                .child("or click to choose"),
                        );
                    if interactive {
                        dropzone
                            .cursor_pointer()
                            .hover_fade(c(t.hover), None)
                            .active(|s| s.opacity(0.82))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.choose_bot_avatar(cx);
                            }))
                            .into_any_element()
                    } else {
                        dropzone.into_any_element()
                    }
                }
            } else {
                render_bot_stage(
                    &bot_id_stage,
                    appearance,
                    None,
                    builtin,
                    BotMood::Idle,
                    196.,
                    self.clock_epoch,
                    if interactive { stage_pop_at } else { None },
                    t,
                    reduced,
                )
            }
        };

        let active_stage = build_stage_for(mode, true, cx);
        let stage_visual: AnyElement = match swap_frame {
            Some((prev_mode, frame)) => {
                let outgoing_stage = build_stage_for(prev_mode, false, cx);
                div()
                    .relative()
                    .w_full()
                    .h(zpx(208.))
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .w_full()
                            .h_full()
                            .left(zpx(frame.out_stage_x))
                            .opacity(frame.out_opacity)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(outgoing_stage),
                    )
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h_full()
                            .left(zpx(frame.in_stage_x))
                            .opacity(frame.in_opacity)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(active_stage),
                    )
                    .into_any_element()
            }
            None => div()
                .w_full()
                .h(zpx(208.))
                .flex()
                .items_center()
                .justify_center()
                .child(active_stage)
                .into_any_element(),
        };

        let footer_t = match swap_frame {
            Some((_, frame)) => frame.ink_presence,
            None => {
                if mode == BotModelMode::Ink {
                    1.0
                } else {
                    0.0
                }
            }
        };
        let footer_interactive = mode == BotModelMode::Ink;
        let stage_footer: Option<AnyElement> = (footer_t > 0.005).then(|| {
            let rand_btn = div()
                .id("bot-cust-randomize")
                .flex_1()
                .h(zpx(28.))
                .rounded(crate::style::r_md())
                .bg(c(t.floating))
                .border_1()
                .border_color(c(t.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap_1p5()
                .t_caption()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text))
                .when(footer_interactive, |d| {
                    d.cursor_pointer()
                        .hover_fade(c(t.hover), Some(c(t.selected)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(d) = &mut this.bots.customize {
                                d.rand_seed = d.rand_seed.wrapping_add(1);
                                d.appearance.portrait = shuffle_ink(d.rand_seed, d.appearance.portrait.tone);
                                d.pop_at = Some(std::time::Instant::now());
                                cx.notify();
                            }
                        }))
                })
                .child(Icon::Shuffle.el(zpx(12.)))
                .child("Randomize");

            let reset_btn = div()
                .id("bot-cust-reset")
                .flex_1()
                .h(zpx(28.))
                .rounded(crate::style::r_md())
                .bg(c(t.floating))
                .border_1()
                .border_color(c(t.border))
                .flex()
                .items_center()
                .justify_center()
                .t_caption()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text_muted))
                .when(footer_interactive, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.text_color(c(t.text)))
                        .hover_fade(c(t.hover), Some(c(t.selected)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(d) = &mut this.bots.customize {
                                d.appearance.portrait = InkPortrait::default();
                                d.pop_at = Some(std::time::Instant::now());
                                cx.notify();
                            }
                        }))
                })
                .child("Reset");

            div()
                .w_full()
                .flex_none()
                .h(zpx(40. * footer_t))
                .overflow_hidden()
                .opacity(footer_t)
                .child(
                    div()
                        .w_full()
                        .pt(zpx(12.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .child(rand_btn)
                        .child(reset_btn),
                )
                .into_any_element()
        });

        let pills_measure_cell = studio_h.left_pills_h.clone();
        let pills_measure_canvas = gpui::canvas(
            move |bounds, window, _| {
                let h = f32::from(bounds.size.height);
                if h > 1. && pills_measure_cell.get().is_none_or(|p| (h - p).abs() > 0.5) {
                    pills_measure_cell.set(Some(h));
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full();

        let left_badge_slot = match swap_frame {
            Some((prev_mode, frame)) => div()
                .relative()
                .min_h(zpx(20.))
                .flex()
                .items_center()
                .when_some(badge_for(prev_mode), |d, b| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .opacity(frame.out_opacity)
                            .child(render_left_badge(b)),
                    )
                })
                .when_some(badge_for(mode), |d, b| {
                    d.child(div().opacity(frame.in_opacity).child(render_left_badge(b)))
                }),
            None => div()
                .min_h(zpx(20.))
                .when_some(badge_for(mode), |d, b| d.child(render_left_badge(b))),
        };

        let name_measure_cell = studio_h.left_name_h.clone();
        let name_measure_canvas = gpui::canvas(
            move |bounds, window, _| {
                let h = f32::from(bounds.size.height);
                if h > 1. && name_measure_cell.get().is_none_or(|p| (h - p).abs() > 0.5) {
                    name_measure_cell.set(Some(h));
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full();

        // Left: Live Studio Stage (supports drag-and-drop for images & GIFs).
        let left_stage = div()
            .id("bot-cust-left-stage")
            .w(zpx(236.))
            .h_full()
            .flex_none()
            .p_4()
            .rounded(crate::style::r_lg())
            .bg(accent.opacity(0.08))
            .border_1()
            .border_color(accent.opacity(0.24))
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| {
                style.border_color(accent).bg(accent.opacity(0.14))
            })
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first().cloned() {
                    this.import_bot_avatar_from_path(path, cx);
                }
            }))
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(left_badge_slot)
                    .child(
                        div()
                            .px_2()
                            .py(zpx(2.))
                            .rounded_full()
                            .bg(accent.opacity(0.18))
                            .t_caption()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(accent)
                            .child(appearance.color.label()),
                    )
                    .child(pills_measure_canvas),
            )
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h(zpx(208.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(stage_visual),
            )
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(zpx(15.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .text_center()
                                    .child(display_name),
                            )
                            .when(!tagline.is_empty(), |d| {
                                d.child(
                                    div()
                                        .t_caption()
                                        .text_color(c(t.text_muted))
                                        .text_center()
                                        .child(tagline),
                                )
                            })
                            .child(name_measure_canvas),
                    )
                    .children(stage_footer),
            );

        // Right: Name + Model Mode + Accent Color + Mode-specific body.
        let name_focused =
            gpui::Focusable::focus_handle(name_input.read(cx), cx).is_focused(window);
        let name_section = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_label("NAME"))
            .child(
                div()
                    .h(zpx(32.))
                    .px_2p5()
                    .rounded(crate::style::r_md())
                    .border_1()
                    .border_color(c(if name_focused { t.accent } else { t.border }))
                    .bg(c(t.surface))
                    .flex()
                    .items_center()
                    .child(div().w_full().child(name_input.clone())),
            );

        let model_options = [
            ("Ink portrait", BotModelMode::Ink),
            ("Image / GIF", BotModelMode::CustomMedia),
        ];
        let model_subtext = |which: BotModelMode| match which {
            BotModelMode::Ink => "Customize facial features and clothing",
            BotModelMode::CustomMedia => "PNG, JPEG, WebP, GIF, or HEIC",
        };
        let model_caption = match swap_frame {
            Some((prev_mode, frame)) => div()
                .relative()
                .w_full()
                .h(zpx(16.))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .t_caption()
                        .text_color(c(t.text_faint))
                        .opacity(frame.out_opacity)
                        .child(model_subtext(prev_mode)),
                )
                .child(
                    div()
                        .t_caption()
                        .text_color(c(t.text_faint))
                        .opacity(frame.in_opacity)
                        .child(model_subtext(mode)),
                ),
            None => div()
                .h(zpx(16.))
                .t_caption()
                .text_color(c(t.text_faint))
                .child(model_subtext(mode)),
        };
        let model_mode_section = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .min_w(zpx(195.))
                    .flex()
                    .flex_col()
                    .gap(zpx(2.))
                    .child(section_label("MODEL"))
                    .child(model_caption),
            )
            .child(self.render_segmented_control(
                "bot-model-mode",
                &model_options,
                mode,
                104.0,
                t,
                cx,
                |this, next, _| {
                    let reduced = this.reduced();
                    if let Some(d) = &mut this.bots.customize
                        && d.mode != next
                    {
                        d.mode_swap
                            .start(d.mode, next, std::time::Instant::now(), reduced);
                        d.mode = next;
                        d.avatar_error = None;
                    }
                },
            ));

        let color_section = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(section_label("ACCENT COLOR"))
            .child(div().flex().flex_row().flex_wrap().gap_2().children(
                BotColor::ALL.iter().copied().map(|col| {
                    let selected = appearance.color == col;
                    let col_accent = c(col.accent_rgba());
                    div()
                        .id(ElementId::Name(format!("bot-col-{:?}", col).into()))
                        .size(zpx(28.))
                        .rounded_full()
                        .p(zpx(2.))
                        .border_2()
                        .border_color(if selected {
                            col_accent
                        } else {
                            gpui::transparent_black()
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .active(|s| s.opacity(0.78))
                        .child(
                            div()
                                .size_full()
                                .rounded_full()
                                .bg(col_accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(selected, |d| {
                                    d.text_color(crate::style::on_custom_accent(col.accent_rgba()))
                                        .child(Icon::Check.el(zpx(12.)))
                                }),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(d) = &mut this.bots.customize {
                                d.appearance.color = col;
                                d.pop_at = Some(std::time::Instant::now());
                                cx.notify();
                            }
                        }))
                }),
            ));

        let build_body_for = |which: BotModelMode, interactive: bool, cx: &mut Context<Self>| {
            if which == BotModelMode::CustomMedia {
                match avatar_error.as_deref() {
                    Some(err) => div()
                        .flex_none()
                        .w_full()
                        .pt_3p5()
                        .child(
                            div()
                                .w_full()
                                .px_2p5()
                                .py_1p5()
                                .rounded(crate::style::r_sm())
                                .bg(c(t.danger).opacity(0.12))
                                .border_1()
                                .border_color(c(t.danger).opacity(0.32))
                                .t_caption()
                                .text_color(c(t.danger))
                                .child(err.to_string()),
                        )
                        .into_any_element(),
                    None => div().flex_none().w_full().h(zpx(0.)).into_any_element(),
                }
            } else {
                let portrait = appearance.portrait;
                div()
                    .flex_none()
                    .w_full()
                    .pt_3p5()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id(("bot-ink-controls", interactive as usize))
                            .max_h(zpx(276.))
                            .when(interactive, |d| d.overflow_y_scroll())
                            .when(!interactive, |d| d.overflow_hidden())
                            .pr_1p5()
                            .child(render_ink_controls(portrait, interactive, t, cx)),
                    )
                    .into_any_element()
            }
        };

        let (in_body_x, in_body_opacity) = match swap_frame {
            Some((_, frame)) => (frame.in_body_x, frame.in_opacity),
            None => (0., 1.),
        };

        let entering_body = div()
            .relative()
            .w_full()
            .flex_none()
            .left(zpx(in_body_x))
            .opacity(in_body_opacity)
            .child(build_body_for(mode, true, cx));

        let mut body_box = div().relative().w_full().flex_none();
        if let Some((prev_mode, frame)) = swap_frame {
            body_box = body_box.child(
                div()
                    .absolute()
                    .top_0()
                    .w_full()
                    .left(zpx(frame.out_body_x))
                    .opacity(frame.out_opacity)
                    .child(build_body_for(prev_mode, false, cx)),
            );
        }
        body_box = body_box.child(entering_body);

        let pills_h_ref = studio_h.left_pills_h.clone();
        let name_h_ref = studio_h.left_name_h.clone();
        let target_h_ref = match mode {
            BotModelMode::Ink => studio_h.ink_h.clone(),
            BotModelMode::CustomMedia => studio_h.media_h.clone(),
        };
        let right_measure_canvas = gpui::canvas(
            move |bounds, window, _| {
                let right_h = f32::from(bounds.size.height);
                if right_h <= 1. {
                    return;
                }
                let pills_h = pills_h_ref.get().unwrap_or(20.0);
                let name_h = name_h_ref.get().unwrap_or(36.0);
                let footer_natural = if mode == BotModelMode::Ink {
                    40.0
                } else {
                    0.0
                };
                let left_natural = 32.0 + 24.0 + 208.0 + pills_h + name_h + footer_natural;
                let desired = left_natural.max(right_h);
                if target_h_ref
                    .get()
                    .is_none_or(|prev| (desired - prev).abs() > 0.5)
                {
                    target_h_ref.set(Some(desired));
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full();

        let right_inner = div()
            .relative()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_3p5()
                    .child(name_section)
                    .child(model_mode_section)
                    .child(color_section),
            )
            .child(body_box)
            .child(right_measure_canvas);

        let right_controls = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .items_start()
            .child(right_inner)
            .when(swap_frame.is_some(), |d| {
                d.child(
                    gpui::canvas(
                        |_, _, _| (),
                        |_, _, window, _| window.request_animation_frame(),
                    )
                    .size_0(),
                )
            });

        let studio_base = div()
            .w_full()
            .flex()
            .flex_row()
            .items_stretch()
            .gap_4()
            .child(left_stage)
            .child(right_controls);
        let active_studio_target = match mode {
            BotModelMode::Ink => studio_h.ink_h.get().or_else(|| studio_h.media_h.get()),
            BotModelMode::CustomMedia => {
                studio_h.media_h.get().or_else(|| studio_h.ink_h.get())
            }
        };
        let studio_row: AnyElement = match active_studio_target {
            Some(target_h) if !reduced => div()
                .relative()
                .w_full()
                .overflow_hidden()
                .with_spring(
                    ElementId::Name(format!("bot-studio-h-{modal_gen}").into()),
                    SpringAnimation::new(BODY_HEIGHT_SPRING).to(px(target_h)),
                    |el, h| el.h(h),
                )
                .child(studio_base.h_full())
                .into_any_element(),
            _ => div()
                .relative()
                .w_full()
                .child(studio_base)
                .into_any_element(),
        };

        let header = div()
            .flex()
            .flex_row()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_size(zpx(15.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .child("Customize teammate"),
                    )
                    .child(div().t_small().text_color(c(t.text_muted)).child(
                        "Edit the name, accent color and ink portrait, or upload an image or GIF.",
                    )),
            )
            .child(
                div()
                    .id("bot-cust-close-x")
                    .size(zpx(24.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::style::r_sm())
                    .text_color(c(t.text_faint))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(t.text)))
                    .hover_fade(c(t.hover), Some(c(t.selected)))
                    .child(Icon::Close.sized(crate::icons::IconSize::Xs))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.dismiss_bot_customizer(cx);
                    })),
            );

        let cancel_btn = text_button("bot-cust-cancel", "Cancel", t)
            .h(zpx(30.))
            .px_3()
            .py_0()
            .flex()
            .items_center()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.dismiss_bot_customizer(cx);
            }));

        let save_base = div()
            .id("bot-cust-save")
            .h(zpx(30.))
            .px_3p5()
            .rounded(crate::style::r_md())
            .flex()
            .items_center()
            .justify_center()
            .t_small()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child("Save changes");

        let save_btn = if can_save {
            save_base
                .bg(accent)
                .text_color(crate::style::on_custom_accent(appearance.color.accent_rgba()))
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.save_bot_customizer(cx);
                }))
        } else {
            save_base.bg(c(t.hover)).text_color(c(t.text_faint))
        };

        let footer_hint = if mode == BotModelMode::CustomMedia && !has_media {
            "Choose an image or GIF to save"
        } else {
            "Esc to cancel"
        };

        let card = div()
            .id(("bot-cust-modal-card", modal_gen as usize))
            .w(zpx(760.))
            .max_w(relative(0.94))
            .p_5()
            .floating_surface(t)
            .rounded(r_xl())
            .shadow(crate::style::elevation_modal(t))
            .flex()
            .flex_col()
            .gap_4()
            .cursor_default()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(header)
            .child(studio_row)
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(c(t.border).opacity(0.7))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .t_caption()
                            .text_color(c(t.text_faint))
                            .child(footer_hint),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(cancel_btn)
                            .child(save_btn),
                    ),
            );

        let card_motion = crate::motion::modal_card(
            card,
            (if leaving { "bot-cust-card-out" } else { "bot-cust-card-in" }, modal_gen as usize),
            leaving,
            reduced,
        );

        let scrim = div()
            .id(("bot-cust-scrim", modal_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.dismiss_bot_customizer(cx);
            }));

        let scrim_id = if leaving {
            "bot-cust-scrim-out"
        } else {
            "bot-cust-scrim-in"
        };
        Some(crate::motion::modal_scrim(
            scrim.child(card_motion),
            (scrim_id, modal_gen as usize),
            leaving,
            reduced,
        ))
    }

    /// Delete confirmation modal for retiring a non-builtin bot.
    pub(super) fn render_delete_bot_modal(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (leaving, del_gen, bot_id) =
            match (&self.bots.confirming_delete, &self.bots.delete_leaving) {
                (Some(id), _) => (false, self.bots.delete_gen, id.clone()),
                (None, Some((g, id))) => (true, *g, id.clone()),
                _ => return None,
            };
        let bot_name = self
            .bots
            .store
            .by_id(&bot_id)
            .map(|b| b.name.clone())
            .unwrap_or_else(|| bot_id.clone());
        let reduced = self.reduced();

        let card = div()
            .id(("bot-delete-card", del_gen as usize))
            .w(zpx(380.))
            .max_w(relative(0.9))
            .p_4()
            .floating_surface(t)
            .rounded(crate::style::r_lg())
            .shadow(crate::style::elevation_modal(t))
            .flex()
            .flex_col()
            .gap_3()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(zpx(15.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .child(format!("Remove {bot_name}?")),
            )
            .child(
                div()
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child("This removes the teammate and their conversation history."),
            )
            .child(
                div()
                    .pt_1()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        text_button("bot-del-cancel", "Cancel", t).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.dismiss_delete_bot(cx);
                            },
                        )),
                    )
                    .child(
                        filled_button("bot-del-confirm", "Remove teammate", t.danger, t).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.commit_delete_bot(bot_id.clone(), cx);
                            }),
                        ),
                    ),
            );

        let card_motion = crate::motion::modal_card(
            card,
            (if leaving { "bot-del-out" } else { "bot-del-in" }, del_gen as usize),
            leaving,
            reduced,
        );

        let scrim = div()
            .id(("bot-del-scrim", del_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.dismiss_delete_bot(cx);
            }))
            .child(card_motion);
        Some(crate::motion::modal_scrim(
            scrim,
            (if leaving { "bot-del-scrim-out" } else { "bot-del-scrim-in" }, del_gen as usize),
            leaving,
            reduced,
        ))
    }

    /// Active harness id fallback used when opening a bot's DM chat.
    fn active_harness_id(&self) -> &str {
        if self.selected_harness.is_empty() || self.selected_harness_is_external() {
            "keel"
        } else {
            &self.selected_harness
        }
    }

    /// Active model id fallback used when opening a bot's DM chat.
    fn active_model_id(&self) -> &str {
        if self.selected_harness_is_external() { "" } else { &self.selected_model }
    }

    /// Summary counts across all bots: `(total_coworkers, running_count, awaiting_count)`.
    pub(super) fn bots_fleet_counts(&self) -> (usize, usize, usize) {
        let mut coworkers = 0usize;
        let mut running = 0usize;
        let mut awaiting = 0usize;
        for bot in &self.bots.store.bots {
            if !bot.is_creator() {
                coworkers += 1;
            }
            match self.bot_display_status(bot) {
                DisplayStatus::Running => running += 1,
                DisplayStatus::AwaitingInput => awaiting += 1,
                _ => {}
            }
        }
        (coworkers, running, awaiting)
    }

    fn recent_bot_filter_nav(&self) -> bool {
        !self.reduced()
            && self
                .bots
                .filter_at
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(180))
    }

    fn set_bot_filter(&mut self, next: BotStatusFilter, cx: &mut Context<Self>) {
        if self.bots.filter == next {
            return;
        }
        self.bots.filter = next;
        self.bots.card_menu_bot = None;
        self.bots.filter_gen = self.bots.filter_gen.wrapping_add(1);
        self.bots.filter_at = Some(std::time::Instant::now());
        self.bots
            .page_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        cx.notify();
    }

    /// WhatsApp-style split Bots workspace: conversation list on the left,
    /// active 1:1 bot chat session (or calm empty stage) on the right.
    pub(super) fn render_bots_page(
        &mut self,
        t: Tokens,
        question_dock: super::question::DockFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let creator = self
            .bots
            .store
            .bots
            .iter()
            .find(|b| b.is_creator())
            .cloned()
            .unwrap_or_else(Bot::dr_keelee);
        let teammates: Vec<Bot> = self
            .bots
            .store
            .bots
            .iter()
            .filter(|b| !b.is_creator())
            .cloned()
            .collect();
        let selected_bot = self
            .bots
            .selected_bot
            .as_deref()
            .and_then(|id| self.bots.store.by_id(id).cloned());

        let left_pane = self.render_bots_list_pane(creator.clone(), &teammates, t, cx);
        let right_pane = match selected_bot {
            Some(bot) => self.render_bots_split_chat(bot, question_dock, t, window, cx),
            None => self.render_bots_split_empty(creator, &teammates, t, cx),
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(c(t.window))
            .flex()
            .flex_row()
            .items_stretch()
            .overflow_hidden()
            .child(left_pane)
            .child(right_pane)
            .into_any_element()
    }

    /// Left conversation master list (`BOTS_LIST_WIDTH` px wide).
    fn render_bots_list_pane(
        &mut self,
        creator: Bot,
        teammates: &[Bot],
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (coworkers, running, awaiting) = self.bots_fleet_counts();
        let active_total = running + awaiting;
        let ready_count = coworkers.saturating_sub(active_total);

        let left_pad = self.workspace_titlebar_left(14.);

        let query = self.bots_filter.read(cx).value().to_string();
        let has_query = !query.trim().is_empty();
        let search = div()
            .w_full()
            .h(zpx(32.))
            .px(zpx(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(7.))
            .rounded_full()
            .bg(c(t.input))
            .border_1()
            .border_color(c(t.border).opacity(0.55))
            .t_small()
            .text_color(c(t.text_muted))
            .child(Icon::Search.el(zpx(13.)).text_color(c(t.text_faint)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.bots_filter.clone().into_any_element()),
            )
            .when(has_query, |d| {
                d.child(
                    div()
                        .id("bots-search-clear-btn")
                        .size(zpx(18.))
                        .flex_none()
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(c(t.text_faint))
                        .hover(|s| s.text_color(c(t.text)))
                        .hover_fade(c(t.hover), None)
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                        .child(Icon::Close.sized(crate::icons::IconSize::Xs))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.bots_filter
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.bots.filter_gen = this.bots.filter_gen.wrapping_add(1);
                            this.bots.filter_at = Some(std::time::Instant::now());
                            cx.notify();
                        })),
                )
            });

        let filter = self.bots.filter;
        let show_filters = active_total > 0 || filter != BotStatusFilter::All;
        let make_filter =
            |id: &'static str, label: &'static str, count: usize, target: BotStatusFilter| {
                let selected = filter == target;
                div()
                    .id(id)
                    .flex_1()
                    .h(zpx(24.))
                    .px(zpx(8.))
                    .rounded_full()
                    .when(selected, |d| d.bg(c(t.surface)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(zpx(5.))
                    .cursor_pointer()
                    .t_caption()
                    .font_weight(if selected {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .text_color(c(if selected { t.text } else { t.text_muted }))
                    .when(!selected, |d| d.hover(|s| s.text_color(c(t.text))))
                    .active(|s| s.opacity(0.72))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_bot_filter(target, cx);
                    }))
                    .child(label)
                    .child(
                        div()
                            .t_caption()
                            .text_color(c(if selected { t.text_muted } else { t.text_faint }))
                            .child(count.to_string()),
                    )
            };
        let filter_bar = show_filters.then(|| {
            div()
                .w_full()
                .p(zpx(2.))
                .rounded_full()
                .bg(c(t.input))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(2.))
                .child(make_filter(
                    "bots-filter-all",
                    "All",
                    coworkers,
                    BotStatusFilter::All,
                ))
                .child(make_filter(
                    "bots-filter-active",
                    "Active",
                    active_total,
                    BotStatusFilter::Active,
                ))
                .child(make_filter(
                    "bots-filter-ready",
                    "Ready",
                    ready_count,
                    BotStatusFilter::Ready,
                ))
        });

        let title_bar = div()
            .w_full()
            .h(crate::style::HEADER_HEIGHT)
            .flex_none()
            .pl(px(left_pad))
            .pr(zpx(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(8.))
            .child(
                div()
                    .flex_none()
                    .text_size(zpx(16.))
                    .line_height(zpx(20.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .child("Team"),
            )
            .child(drag_region("bots-list-drag"))
            .child(
                icon_button("bots-new-btn", Icon::Plus, t)
                    .aria_label("Add teammate")
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| crate::view::tooltip::Tip::new("Add teammate", t))
                            .into()
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_bot(DR_KEELEE_ID, cx);
                        this.composer.update(cx, |s, cx| s.focus(window, cx));
                    })),
            );

        let controls_bar = div()
            .w_full()
            .flex_none()
            .px(zpx(12.))
            .pb(zpx(10.))
            .flex()
            .flex_col()
            .gap(zpx(8.))
            .border_b_1()
            .border_color(c(t.border).opacity(0.6))
            .child(search)
            .children(filter_bar);

        let creator_room = self.render_bot_room(creator, true, t, cx);
        let directory = self.render_bots_directory(teammates, t, cx);
        let hairline = || {
            div()
                .h(px(1.))
                .ml(zpx(58.))
                .mr(zpx(8.))
                .bg(c(t.border).opacity(0.5))
        };

        div()
            .w(zpx(BOTS_LIST_WIDTH))
            .flex_none()
            .h_full()
            .bg(c(t.window))
            .border_r_1()
            .border_color(c(t.border).opacity(0.72))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(title_bar)
            .child(controls_bar)
            .child(
                div()
                    .id("bots-page-scroll")
                    .track_scroll(&self.bots.page_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .px(zpx(8.))
                    .py(zpx(8.))
                    .flex()
                    .flex_col()
                    .child(creator_room)
                    .child(div().py(zpx(6.)).child(hairline()))
                    .child(directory),
            )
            .into_any_element()
    }

    /// Calm WhatsApp-style resting view in the right pane before a bot conversation is chosen.
    fn render_bots_split_empty(
        &mut self,
        creator: Bot,
        teammates: &[Bot],
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduced = self.reduced();
        let mut cluster: Vec<Bot> = Vec::with_capacity(4);
        cluster.push(creator.clone());
        for bot in teammates.iter().take(3) {
            cluster.push(bot.clone());
        }

        let avatars = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .children(cluster.iter().enumerate().map(|(ix, bot)| {
                let avatar_path = self.bot_avatar_path(bot);
                let accent = c(bot.appearance.color.accent_rgba());
                div()
                    .size(zpx(48.))
                    .flex_none()
                    .when(ix > 0, |d| d.ml(zpx(-10.)))
                    .rounded_full()
                    .p(zpx(2.))
                    .bg(c(t.window))
                    .child(
                        div()
                            .size_full()
                            .rounded_full()
                            .bg(accent.opacity(0.14))
                            .border_1()
                            .border_color(accent.opacity(0.28))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(render_bot_avatar(
                                &bot.id,
                                bot.appearance,
                                avatar_path.as_deref(),
                                bot.is_creator(),
                                BotMood::Idle,
                                if avatar_path.is_some() { 42. } else { 36. },
                                self.clock_epoch,
                                t,
                                reduced,
                            )),
                    )
            }));

        let center = div()
            .max_w(zpx(380.))
            .flex()
            .flex_col()
            .items_center()
            .gap(zpx(14.))
            .child(avatars)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .text_size(zpx(17.))
                            .line_height(zpx(22.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .text_center()
                            .child("Choose a teammate to start chatting"),
                    )
                    .child(
                        div()
                            .t_small()
                            .text_color(c(t.text_muted))
                            .text_center()
                            .child(
                                "Direct conversations have full local access. Choose a teammate on the left, or ask Dr. Keelee to add one.",
                            ),
                    ),
            )
            .child(
                div()
                    .id("bots-empty-open-creator")
                    .mt(zpx(2.))
                    .h(zpx(32.))
                    .px(zpx(14.))
                    .rounded_full()
                    .bg(c(t.surface))
                    .border_1()
                    .border_color(c(t.border))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(zpx(7.))
                    .cursor_pointer()
                    .t_small()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text))
                    .hover_fade(c(t.hover), Some(c(t.selected)))
                    .child(Icon::Info.el(zpx(14.)).text_color(c(t.text_muted)))
                    .child(format!("Open {}", creator.name))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_bot(DR_KEELEE_ID, cx);
                    })),
            );

        let pane_gen = self.bots.right_pane_gen as usize;
        div()
            .id("bots-split-empty")
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(c(t.window))
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .h(crate::style::HEADER_HEIGHT)
                    .flex_none()
                    .flex()
                    .flex_row()
                    .child(drag_region("bots-empty-drag")),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(zpx(24.))
                    .pb(zpx(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::motion::appear(
                        center,
                        ("bots-split-empty-in", pane_gen),
                        crate::motion::BASE,
                        6.,
                        reduced,
                    )),
            )
            .into_any_element()
    }

    /// Right pane in the split Bots workspace: full 1:1 DM header, transcript/welcome,
    /// and composer docked inside the split column.
    fn render_bots_split_chat(
        &mut self,
        bot: Bot,
        question_dock: super::question::DockFrame,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat_bound = bot.chat_id.as_deref().is_some()
            && bot.chat_id.as_deref() == self.current_chat.as_deref();
        let hydrated = chat_bound
            && self.chat_stream.is_some()
            && !self.parse_in_flight
            && self.dirty.is_empty();
        let empty_dm = (chat_bound
            && hydrated
            && self.messages.is_empty()
            && self.transcript.items.is_empty()
            && !self.awaiting_first_output
            && !self.dev_live
            && !self.bot_loader_presence.mounted(std::time::Instant::now())
            && self.active_status() != Some(ChatStatus::Running))
            || (!chat_bound && bot.chat_id.is_none());

        let body: AnyElement = if empty_dm {
            self.render_bot_welcome(bot.clone(), t, cx)
        } else if chat_bound {
            self.render_transcript(t, window, cx).into_any_element()
        } else {
            // Brief frame while switching to a populated bot chat — hold steady without flashing welcome.
            div().flex_1().min_h_0().into_any_element()
        };

        let mut pane = div()
            .id(("bots-split-chat", self.bots.right_pane_gen as usize))
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(c(t.window))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(body)
            .when(chat_bound && self.transcript.items.is_empty(), |d| {
                d.children(self.render_thinking(t, window))
            })
            .child(self.render_bot_header(bot.clone(), t, window, cx));

        if chat_bound || bot.chat_id.is_none() {
            self.sync_chat_timeline(t, cx);
            let composer =
                (!chat_bound || !question_dock.show_card || question_dock.moving).then(|| {
                    self.render_bot_composer(&bot, t, window, cx)
                        .into_any_element()
                });
            if chat_bound {
                pane = pane.child(self.render_chat_dock(
                    question_dock,
                    composer,
                    false,
                    t,
                    window,
                    cx,
                ));
            } else {
                pane = pane.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .children(composer),
                )
                .child(self.timeline_view.clone());
            }
        }

        pane.into_any_element()
    }

    /// `1` while this bot is running, easing to `0` over 160ms when the run
    /// ends. Idle bots that have never run have no map entry and cost nothing.
    fn bot_presence_run(&mut self, bot_id: &str, working: bool, reduced: bool) -> (f32, bool) {
        let now = Instant::now();
        if working {
            let fade = self.bots.presence.entry(bot_id.to_string()).or_insert_with(|| {
                Fade::new_with(true, Duration::from_millis(1), crate::motion::BASE, true)
            });
            fade.set(true, now, reduced);
            fade.value(now)
        } else if let Some(fade) = self.bots.presence.get_mut(bot_id) {
            fade.set(false, now, reduced);
            let (v, moving) = fade.value(now);
            if !moving && v <= 0.001 {
                self.bots.presence.remove(bot_id);
                (0., false)
            } else {
                (v, moving)
            }
        } else {
            (0., false)
        }
    }

    /// One conversation row. `pinned` is Dr. Keelee, kept at the top of the inbox.
    fn render_bot_room(
        &mut self,
        bot: Bot,
        pinned: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduced = self.reduced();
        let status = self.bot_display_status(&bot);
        let working = status == DisplayStatus::Running;
        let awaiting = status == DisplayStatus::AwaitingInput;
        let aborted = status == DisplayStatus::Aborted;
        let accent = c(bot.appearance.color.accent_rgba());
        let has_thread = bot.chat_id.is_some();
        let active = if self.main_page() == crate::view::main_route::MainPage::Bots {
            self.bots.selected_bot.as_deref() == Some(bot.id.as_str())
        } else {
            has_thread && bot.chat_id.as_deref() == self.current_chat.as_deref()
        };
        let preview = self.bot_room_preview(&bot);
        let time = self.bot_room_time(&bot);
        let unread = self.bot_unread_mark(&bot, t);

        let open_id = bot.id.clone();
        let menu_toggle_id = bot.id.clone();

        let menu_is_open = self.bots.card_menu_bot.as_deref() == Some(bot.id.as_str());
        let is_menu_owner = self.bots.card_menu_owner.as_deref() == Some(bot.id.as_str());
        let card_menu = if pinned {
            None
        } else if menu_is_open || is_menu_owner {
            self.menu_phase("bot-card-menu", menu_is_open, cx)
                .map(|leaving| {
                    let id_info = bot.id.clone();
                    let id_cust = bot.id.clone();
                    let id_reset = bot.id.clone();
                    let id_del = bot.id.clone();
                    let mut items: Vec<AnyElement> = vec![
                        menu_action("bot-card-menu-info", Icon::Info.el(zpx(14.)), false, t)
                            .child("Info")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.bots.card_menu_bot = None;
                                this.open_bot_info(&id_info, cx);
                            }))
                            .into_any_element(),
                        menu_action("bot-card-menu-cust", Icon::PenLine.el(zpx(14.)), false, t)
                            .child("Customize")
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.bots.card_menu_bot = None;
                                this.open_bot_customizer(&id_cust, window, cx);
                            }))
                            .into_any_element(),
                    ];
                    if has_thread {
                        items.push(
                            menu_action("bot-card-menu-reset", Icon::Reset.el(zpx(14.)), false, t)
                                .child("Clear conversation")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.bots.card_menu_bot = None;
                                    this.reset_bot_chat(&id_reset, cx);
                                }))
                                .into_any_element(),
                        );
                    }
                    items.push(menu_separator(t).into_any_element());
                    items.push(
                        menu_action("bot-card-menu-retire", Icon::Trash.el(zpx(14.)), true, t)
                            .child("Remove teammate")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.bots.card_menu_bot = None;
                                this.ask_delete_bot(id_del.clone(), cx);
                            }))
                            .into_any_element(),
                    );
                    let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                        this.note_menu_dismissed("bot-card-menu");
                        this.bots.card_menu_bot = None;
                        cx.notify();
                    });
                    sidebar_menu_at(
                        "bot-card-menu",
                        t,
                        184.,
                        -160.,
                        28.,
                        leaving,
                        reduced,
                        dismiss,
                        items,
                    )
                })
        } else {
            None
        };

        let has_unread = unread.is_some();
        let avatar_size = 38.;
        let group = format!("bot-room-{}", bot.id);
        let room_id = format!("bot-room-row-{}", bot.id);
        let (presence_run, presence_fading) = self.bot_presence_run(&bot.id, working, reduced);

        let row = div()
            .id(ElementId::Name(room_id.into()))
            .group(group.clone())
            .hover_probe(group.clone())
            .relative()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(11.))
            .px(zpx(10.))
            .py(zpx(9.))
            .min_h(zpx(60.))
            .cursor_pointer()
            .rounded(zpx(10.))
            .when(active, |d| d.bg(c(t.selected)))
            .when(!active, |d| d.hover_fade(c(t.hover), None))
            .active(|s| s.opacity(0.84))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.open_bot(&open_id, cx);
            }))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .size(zpx(avatar_size))
                    .child(
                        div()
                            .size(zpx(avatar_size))
                            .rounded_full()
                            .bg(accent.opacity(TEAM_AVATAR_TINT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child({
                                let avatar_path = self.bot_avatar_path(&bot);
                                let avatar_dim =
                                    framed_avatar_size(avatar_size, avatar_path.is_some());
                                render_bot_avatar(
                                    &bot.id,
                                    bot.appearance,
                                    avatar_path.as_deref(),
                                    bot.is_creator(),
                                    if working {
                                        BotMood::Working
                                    } else if awaiting {
                                        BotMood::Awaiting
                                    } else {
                                        BotMood::Idle
                                    },
                                    avatar_dim,
                                    self.clock_epoch,
                                    t,
                                    reduced,
                                )
                            }),
                    )
                    .child(room_presence_dot(
                        &bot.id,
                        accent,
                        presence_run,
                        awaiting,
                        aborted,
                        active,
                        t,
                        reduced,
                        presence_fading,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(zpx(3.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(zpx(14.))
                                    .line_height(zpx(19.))
                                    .font_weight(if active || has_unread {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::MEDIUM
                                    })
                                    .text_color(c(t.text))
                                    .child(bot.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .t_caption()
                                    .text_color(c(if has_unread { t.accent } else { t.text_faint }))
                                    .child(time),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .t_small()
                                    .text_color(c(if has_unread {
                                        t.text
                                    } else if has_thread {
                                        t.text_muted
                                    } else {
                                        t.text_faint
                                    }))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(preview),
                            )
                            .children(unread),
                    ),
            )
            .when(!pinned, |d| {
                d.child(
                    div()
                        .absolute()
                        .right(zpx(12.))
                        .bottom(zpx(8.))
                        .child(
                            reveal_on_hover(
                                ElementId::Name(format!("bot-room-more-{}", bot.id).into()),
                                group.clone(),
                                0.,
                                1.,
                                super::settings::icon_button(
                                    format!("bot-room-more-btn-{}", bot.id),
                                    Icon::Ellipsis,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        if this.menu_just_dismissed("bot-card-menu") {
                                            return;
                                        }
                                        if this.bots.card_menu_bot.as_deref()
                                            == Some(menu_toggle_id.as_str())
                                        {
                                            this.bots.card_menu_bot = None;
                                        } else {
                                            this.bots.card_menu_owner =
                                                Some(menu_toggle_id.clone());
                                            this.bots.card_menu_bot = Some(menu_toggle_id.clone());
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .with_offset(4., 0.),
                        )
                        .children(card_menu),
                )
            });

        row.into_any_element()
    }

    fn render_bots_directory(
        &mut self,
        teammates: &[Bot],
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let query = self.bots_filter.read(cx).value().to_string();
        let needle = query.trim().to_lowercase();
        let filter = self.bots.filter;

        let mut rooms: Vec<(Bot, DisplayStatus, i64)> = teammates
            .iter()
            .filter(|bot| {
                let status = self.bot_display_status(bot);
                let is_active = matches!(
                    status,
                    DisplayStatus::Running | DisplayStatus::AwaitingInput
                );
                match filter {
                    BotStatusFilter::All => {}
                    BotStatusFilter::Active if !is_active => return false,
                    BotStatusFilter::Ready if is_active => return false,
                    _ => {}
                }
                if needle.is_empty() {
                    return true;
                }
                let in_name = bot.name.to_lowercase().contains(&needle);
                let in_tag = bot.tagline.to_lowercase().contains(&needle);
                let in_rules = bot
                    .anti_jobs
                    .iter()
                    .any(|r| r.to_lowercase().contains(&needle));
                let in_preview = bot
                    .chat_id
                    .as_deref()
                    .and_then(|id| self.state.chats.get(id))
                    .is_some_and(|chat| chat.last_message_preview.to_lowercase().contains(&needle));
                in_name || in_tag || in_rules || in_preview
            })
            .map(|bot| {
                let status = self.bot_display_status(bot);
                let at = bot
                    .chat_id
                    .as_deref()
                    .and_then(|id| self.state.chats.get(id))
                    .map(|chat| chat.last_message_at)
                    .unwrap_or(0);
                (bot.clone(), status, at)
            })
            .collect();

        rooms.sort_by(|a, b| {
            bot_room_rank(a.1)
                .cmp(&bot_room_rank(b.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
        });

        let content: AnyElement = if teammates.is_empty() {
            self.render_bots_empty(t, cx)
        } else if rooms.is_empty() {
            div()
                .w_full()
                .py(zpx(28.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(zpx(8.))
                .child(
                    div()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child("No conversations match."),
                )
                .child(
                    div()
                        .id("bots-reset-filter-btn")
                        .h(zpx(26.))
                        .px(zpx(10.))
                        .rounded_full()
                        .bg(c(t.surface))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .t_caption()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .hover_fade(c(t.hover), None)
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                        .child("Clear search")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.bots.filter = BotStatusFilter::All;
                            this.bots_filter
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.bots.filter_gen = this.bots.filter_gen.wrapping_add(1);
                            this.bots.filter_at = Some(std::time::Instant::now());
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else {
            let mut list = div().w_full().flex().flex_col().gap(zpx(2.));
            for (bot, _, _) in &rooms {
                list = list.child(self.render_bot_room(bot.clone(), false, t, cx));
            }
            let filter_gen = self.bots.filter_gen as usize;
            let filter_anim = self.recent_bot_filter_nav();
            list.with_animation(
                ("bots-grid-filter", filter_gen),
                gpui::Animation::new(std::time::Duration::from_millis(160))
                    .with_easing(crate::motion::ease_out_strong),
                move |el, delta| {
                    if filter_anim { el.opacity(delta) } else { el }
                },
            )
            .into_any_element()
        };

        content
    }

    fn render_bots_empty(&mut self, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let starters: [(&'static str, &'static str, &'static str); 3] = [
            (
                "Code Reviewer",
                "Catches bugs and edge cases. Skips formatting debates.",
                "Create a PR reviewer teammate who catches bugs, edge cases, and overengineering. Keep reviews concise and skip formatting debates.",
            ),
            (
                "Writing Editor",
                "Tightens docs and changelogs. Keeps your voice.",
                "Create a technical writing teammate who tightens prose and cuts filler while keeping my voice.",
            ),
            (
                "Release Buddy",
                "Checks notes, migrations, and the ship list.",
                "Create a release checklist teammate who verifies diffs, migrations, and readiness to ship.",
            ),
        ];

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(zpx(2.))
            .children(
                starters
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (title, desc, prompt))| {
                        let prompt = prompt.to_string();
                        div().w_full().child(
                            div()
                                .id(ElementId::Name(format!("bots-empty-starter-{ix}").into()))
                                .w_full()
                                .min_h(zpx(64.))
                                .px(zpx(12.))
                                .py(zpx(10.))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(12.))
                                .cursor_pointer()
                                .rounded(zpx(8.))
                                .hover_fade(c(t.hover), None)
                                .child(
                                    div()
                                        .size(zpx(40.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(c(t.surface))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(c(t.text_faint))
                                        .child(Icon::Plus.el(zpx(14.))),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(zpx(4.))
                                        .child(
                                            div()
                                                .text_size(zpx(14.5))
                                                .line_height(zpx(20.))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(c(t.text))
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .t_small()
                                                .text_color(c(t.text_muted))
                                                .truncate()
                                                .child(desc),
                                        ),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.open_bot_with_prompt(
                                        DR_KEELEE_ID,
                                        prompt.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Open the Bot Info modal showing created timestamp, system prompt, and guardrails.
    pub(super) fn open_bot_info(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        if self.bots.store.by_id(bot_id).is_none() {
            return;
        }
        self.close_menus(cx);
        self.bots.info_gen = self.bots.info_gen.wrapping_add(1);
        self.bots.info_bot = Some(bot_id.to_string());
        self.bots.info_instructions = false;
        self.bots.info_activity = false;
        self.bots.recent_notes = None;
        self.bots.info_leaving = None;
        self.bots.info_copied_at = None;
        self.bots
            .info_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        cx.notify();
    }

    pub(super) fn dismiss_bot_info(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.bots.info_bot.take() {
            let info_gen = self.bots.info_gen;
            self.bots.info_leaving = Some((info_gen, id));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::FAST + std::time::Duration::from_millis(30))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this
                        .bots
                        .info_leaving
                        .as_ref()
                        .is_some_and(|(g, _)| *g == info_gen)
                    {
                        this.bots.info_leaving = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        }
    }

    fn teammate_id_front(&self, bot: &Bot, t: Tokens) -> AnyElement {
        let accent = c(bot.appearance.color.accent_rgba());
        let label = |text: &'static str| {
            div()
                .text_size(zpx(10.))
                .line_height(zpx(14.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(t.text_muted))
                .child(text)
        };
        let field = |title: &'static str, value: String| {
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .child(label(title))
                .child(div().t_small().text_color(c(t.text)).child(value))
        };

        // Fine interlaced lines behind the portrait echo printed ID stock.
        let engraving = gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let at = |x: f32, y: f32| {
                    gpui::point(
                        bounds.origin.x + bounds.size.width * x,
                        bounds.origin.y + bounds.size.height * y,
                    )
                };
                let mut lines = gpui::PathBuilder::stroke(zpx(0.65));
                for i in -6..=32 {
                    let y = i as f32 / 26.;
                    for bend in [-0.42, 0.42] {
                        lines.move_to(at(0., y));
                        lines.cubic_bezier_to(at(1., y), at(0.35, y + bend), at(0.65, y - bend));
                    }
                }
                if let Ok(path) = lines.build() {
                    window.paint_path(path, accent.opacity(0.24));
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        let portrait = div()
            .relative()
            .flex_none()
            .w(zpx(146.))
            .h(zpx(182.))
            .overflow_hidden()
            .rounded(r_md())
            .border_1()
            .border_color(accent.opacity(0.32))
            .bg(accent.opacity(TEAM_AVATAR_TINT))
            .flex()
            .items_center()
            .justify_center()
            .child(engraving)
            .child(match self.bot_avatar_path(bot) {
                Some(path) => gpui::img(path)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element(),
                None => render_bot_avatar(
                    &bot.id,
                    bot.appearance,
                    None,
                    bot.is_creator(),
                    BotMood::Idle,
                    142.,
                    self.clock_epoch,
                    t,
                    self.reduced(),
                ),
            });

        let kind = if bot.builtin { "Built-in" } else { "Teammate" };
        let chat = if bot.chat_id.is_some() {
            "Active DM"
        } else {
            "Not started"
        };
        // Keep the seal in its own column so longer names and dates can wrap.
        let stamp = div()
            .relative()
            .size(zpx(72.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .text_color(accent)
            .opacity(0.8)
            .child(Icon::StampRing.el(zpx(72.)).absolute().inset_0())
            .child(
                Icon::LogoKeel
                    .el(zpx(40.))
                    .with_transformation(gpui::Transformation::rotate(gpui::radians(
                        -12_f32.to_radians(),
                    ))),
            );
        let details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(zpx(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(2.))
                    .child(
                        div()
                            .text_size(zpx(25.))
                            .line_height(zpx(30.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .child(bot.name.clone()),
                    )
                    .when(!bot.tagline.is_empty(), |el| {
                        el.child(
                            div()
                                .t_body()
                                .text_color(c(t.text_muted))
                                .child(bot.tagline.clone()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .gap_3()
                                    .child(field("TYPE", kind.to_string()))
                                    .child(field("CONVERSATION", chat.to_string())),
                            )
                            .child(div().flex().child(field(
                                "CREATED",
                                format_bot_created_at(bot.created_at, bot.builtin),
                            ))),
                    )
                    .child(stamp),
            )
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(c(t.border))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(label("TEAMMATE ID"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .t_small()
                            .font_family(crate::style::MONO)
                            .text_color(c(t.text))
                            .child(bot.id.clone()),
                    ),
            );

        div()
            .w_full()
            .min_h(relative(1.))
            .flex_none()
            .flex()
            .items_center()
            .gap(zpx(22.))
            .child(portrait)
            .child(details)
            .into_any_element()
    }

    fn teammate_instructions(&self, bot: &Bot, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let is_creator = bot.is_creator();
        let prompt_text = if !bot.system_prompt.trim().is_empty() {
            bot.system_prompt.trim().to_string()
        } else if is_creator {
            "Built-in Dr. Keelee lab architect prompt".to_string()
        } else {
            "No custom system prompt.".to_string()
        };
        let has_prompt = !bot.system_prompt.trim().is_empty();
        let copied_recently = self
            .bots
            .info_copied_at
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(1600));
        let prompt_for_copy = bot.system_prompt.trim().to_string();

        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(zpx(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .t_caption()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text_muted))
                                    .child("SYSTEM PROMPT"),
                            )
                            .when(has_prompt, |d| {
                                d.child(
                                    div()
                                        .id("bot-info-copy-prompt")
                                        .h(zpx(22.))
                                        .px(zpx(7.))
                                        .rounded(crate::style::r_sm())
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(zpx(4.))
                                        .cursor_pointer()
                                        .t_caption()
                                        .text_color(c(if copied_recently {
                                            t.accent
                                        } else {
                                            t.text_muted
                                        }))
                                        .hover(|s| s.text_color(c(t.text)))
                                        .hover_fade(c(t.hover), None)
                                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                        .child(
                                            if copied_recently {
                                                Icon::Check
                                            } else {
                                                Icon::Copy
                                            }
                                            .el(zpx(11.)),
                                        )
                                        .child(if copied_recently { "Copied" } else { "Copy" })
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                cx.write_to_clipboard(
                                                    gpui::ClipboardItem::new_string(
                                                        prompt_for_copy.clone(),
                                                    ),
                                                );
                                                this.bots.info_copied_at =
                                                    Some(std::time::Instant::now());
                                                cx.notify();
                                            },
                                        )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(zpx(12.))
                            .rounded(r_md())
                            .bg(c(t.surface))
                            .border_1()
                            .border_color(c(t.border).opacity(0.8))
                            .t_small()
                            .text_color(c(if has_prompt { t.text } else { t.text_muted }))
                            .child(prompt_text),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .child(
                                div()
                                    .t_caption()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text_muted))
                                    .child("GUARDRAILS (ANTI-JOBS)"),
                            )
                            .when(!bot.anti_jobs.is_empty(), |d| {
                                d.child(
                                    div()
                                        .tabular_figures()
                                        .t_caption()
                                        .text_color(c(t.text_faint))
                                        .child(bot.anti_jobs.len().to_string()),
                                )
                            }),
                    )
                    .child(if bot.anti_jobs.is_empty() {
                        div()
                            .w_full()
                            .p(zpx(12.))
                            .rounded(r_md())
                            .bg(c(t.surface))
                            .border_1()
                            .border_color(c(t.border).opacity(0.8))
                            .t_small()
                            .text_color(c(t.text_muted))
                            .child("No guardrails configured.")
                    } else {
                        div()
                            .w_full()
                            .p(zpx(12.))
                            .rounded(r_md())
                            .bg(c(t.surface))
                            .border_1()
                            .border_color(c(t.border).opacity(0.8))
                            .flex()
                            .flex_col()
                            .gap(zpx(6.))
                            .children(bot.anti_jobs.iter().map(|rule| {
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_row()
                                    .items_start()
                                    .gap(zpx(7.))
                                    .t_small()
                                    .text_color(c(t.text))
                                    .child(div().flex_none().text_color(c(t.text_faint)).child("•"))
                                    .child(div().flex_1().min_w_0().child(rule.clone()))
                            }))
                    }),
            )
            .into_any_element()
    }

    fn show_bot_activity(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.bots.info_bot.clone() else { return };
        self.bots.info_activity = true;
        self.bots.info_instructions = false;
        self.bots.recent_notes = None;
        self.bots.info_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.load_automations(cx);
        cx.notify();
        let Some(client) = self.client.clone() else {
            self.bots.recent_notes = Some(Err("Reconnect to view memory.".into()));
            return;
        };
        let generation = self.bots.info_gen;
        cx.spawn(async move |this, cx| {
            let notes = client.call("bot_activity", serde_json::json!({"id": id})).await
                .ok().and_then(|data| serde_json::from_value(data["notes"].clone()).ok())
                .ok_or_else(|| "Could not load saved notes.".to_owned());
            let _ = this.update(cx, |this, cx| {
                if this.bots.info_gen == generation && this.bots.info_bot.as_ref() == Some(&id) {
                    this.bots.recent_notes = Some(notes);
                    cx.notify();
                }
            });
        }).detach();
    }

    fn teammate_activity(&self, bot: &Bot, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let heading = |title: &'static str| div().pt_2().t_caption()
            .font_weight(gpui::FontWeight::SEMIBOLD).text_color(c(t.text_muted)).child(title);
        let hint = |label: String| div().t_small().text_color(c(t.text_muted)).child(label);
        let mut chats: Vec<_> = self.state.chats.values().filter(|chat| {
            !chat.tombstoned && (bot.chat_id.as_ref() == Some(&chat.id)
                || self.bots.active.get(&chat.id).is_some_and(|runs| runs.iter().any(|(id, _)| id == &bot.id)))
                && matches!(chat.status, ChatStatus::Running | ChatStatus::AwaitingInput)
        }).collect();
        chats.sort_by_key(|chat| std::cmp::Reverse(chat.last_message_at));
        let routines: Vec<_> = self.automations.entries.iter()
            .filter(|entry| entry.config.teammate_id.as_ref() == Some(&bot.id)).collect();
        let mut body = div().w_full().flex_none().flex().flex_col().gap_2().text_color(c(t.text))
            .child(heading("ACTIVE CHATS"))
            .when(chats.is_empty(), |d| d.child(hint("No work in progress.".into())))
            .children(chats.into_iter().enumerate().map(|(index, chat)| {
                let id = chat.id.clone();
                let status = if chat.status == ChatStatus::AwaitingInput { "Needs input" } else { "Working" };
                div().id(("team-activity", index)).p_2().rounded(r_md()).bg(c(t.surface))
                    .cursor_pointer().hover_fade(c(t.hover), None).t_small()
                    .child(format!("{status} · {}", chat.title))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.dismiss_bot_info(cx);
                        this.open_from_banner(&id, window, cx);
                    }))
            }))
            .child(heading("ROUTINES"))
            .when(routines.is_empty(), |d| d.child(hint("Assign a routine in Automations.".into())))
            .children(routines.into_iter().map(|entry| {
                let cfg = &entry.config;
                let schedule = if cfg.enabled { cfg.schedule.summary() } else { "Paused".into() };
                hint(format!("{} · {schedule}", cfg.name))
            }))
            .child(heading("RECENT MEMORY"));
        body = match &self.bots.recent_notes {
            None => body.child(hint("Loading notes…".into())),
            Some(Err(reason)) => body.child(hint(reason.clone())),
            Some(Ok(notes)) if notes.is_empty() => body.child(hint("No saved notes yet.".into())),
            Some(Ok(notes)) => body.child(hint("Latest 30 notes. Clearing a conversation keeps these notes.".into()))
                .children(notes.iter().map(|note| div().p_2().rounded(r_md()).bg(c(t.surface)).t_small().child(note.clone()))),
        };
        body.into_any_element()
    }

    /// Modal displaying a bot's details, creation timestamp, system prompt, and guardrails.
    pub(super) fn render_bot_info_modal(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (leaving, info_gen, bot_id) = match (&self.bots.info_bot, &self.bots.info_leaving) {
            (Some(id), _) => (false, self.bots.info_gen, id.clone()),
            (None, Some((g, id))) => (true, *g, id.clone()),
            _ => return None,
        };
        let bot = self.bots.store.by_id(&bot_id).cloned()?;
        let reduced = self.reduced();
        let is_creator = bot.is_creator();
        let activity = self.bots.info_activity;
        let instructions = self.bots.info_instructions;
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .pb_3()
            .border_b_1()
            .border_color(c(t.border))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .t_caption()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text_muted))
                    .child(if activity {
                        format!("{} · Activity", bot.name)
                    } else if instructions {
                        bot.name.clone()
                    } else {
                        "TEAM IDENTITY CARD".to_string()
                    }),
            )
            .child(
                super::controls::close_icon_button("bot-info-close-x", t).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.dismiss_bot_info(cx);
                    },
                )),
            );

        let body_scroll = div()
            .id("bot-info-scroll")
            .track_scroll(&self.bots.info_scroll)
            .w_full()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .pr(zpx(4.))
            .child(if activity {
                self.teammate_activity(&bot, t, cx)
            } else if instructions {
                self.teammate_instructions(&bot, t, cx)
            } else {
                self.teammate_id_front(&bot, t)
            });

        let footer = div()
            .flex_none()
            .pt_2()
            .border_t_1()
            .border_color(c(t.border).opacity(0.7))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                text_button(
                    "bot-info-side",
                    if instructions || activity {
                        "Back to ID card"
                    } else {
                        "Prompt & guardrails"
                    },
                    t,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.bots.info_instructions = !this.bots.info_instructions && !this.bots.info_activity;
                    this.bots.info_activity = false;
                    this.bots
                        .info_scroll
                        .set_offset(gpui::point(px(0.), px(0.)));
                    cx.notify();
                })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .child(text_button("bot-activity", if activity { "Refresh" } else { "Activity" }, t)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.show_bot_activity(cx))))
                    .when(!is_creator, |d| {
                        let cust_id = bot.id.clone();
                        d.child(
                            div()
                                .id("bot-info-customize-btn")
                                .h(zpx(28.))
                                .px(zpx(10.))
                                .rounded(r_md())
                                .border_1()
                                .border_color(c(t.border))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(5.))
                                .cursor_pointer()
                                .t_small()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text))
                                .hover_fade(c(t.hover), None)
                                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                                .child(Icon::PenLine.el(zpx(12.)))
                                .child("Customize")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.dismiss_bot_info(cx);
                                    this.open_bot_customizer(&cust_id, window, cx);
                                })),
                        )
                    })
                    .child(
                        text_button("bot-info-done-btn", "Done", t).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.dismiss_bot_info(cx);
                            },
                        )),
                    ),
            );

        let card = div()
            .id(("bot-info-modal-card", info_gen as usize))
            .w(zpx(560.))
            .h(zpx(354.))
            .max_h(relative(0.92))
            .max_w(relative(0.92))
            .p_5()
            .floating_surface(t)
            .rounded(r_xl())
            .shadow(crate::style::elevation_modal(t))
            .flex()
            .flex_col()
            .gap_4()
            .cursor_default()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(header)
            .child(body_scroll)
            .child(footer);

        let card_motion = crate::motion::modal_card(
            card,
            (
                if leaving {
                    "bot-info-card-out"
                } else {
                    "bot-info-card-in"
                },
                info_gen as usize,
            ),
            leaving,
            reduced,
        );

        let scrim = div()
            .id(("bot-info-scrim", info_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.dismiss_bot_info(cx);
            }));

        let scrim_id = if leaving {
            "bot-info-scrim-out"
        } else {
            "bot-info-scrim-in"
        };
        Some(crate::motion::modal_scrim(
            scrim.child(card_motion),
            (scrim_id, info_gen as usize),
            leaving,
            reduced,
        ))
    }
}

/// Live fill is the bot's own `appearance.color.accent_rgba()` — the same
/// solid swatch as the Customizer "ACCENT COLOR" chips and UI badges, not
/// the 12% avatar-circle tint and not theme `success`.
const PRESENCE_RING: f32 = 12.;
const PRESENCE_CORE: f32 = 7.;
const PRESENCE_HALO: f32 = 16.;
/// Halo trough/peak. Soft enough to read as a glow, not a second disc.
const PRESENCE_HALO_LO: f32 = 0.25;
const PRESENCE_HALO_HI: f32 = 0.62;

fn presence_core_color(
    t: Tokens,
    live: gpui::Hsla,
    run: f32,
    awaiting: bool,
    aborted: bool,
) -> gpui::Hsla {
    if awaiting {
        c(t.warning)
    } else if aborted {
        c(t.danger)
    } else {
        c(t.text_faint).blend(live.opacity(run))
    }
}

fn presence_halo_opacity(pulse: f32, run: f32) -> f32 {
    pulse * run
}

/// Corner presence on a sidebar room: idle grey, live bot accent with a
/// breathing halo while running, and a 160ms ease_out_strong return to grey.
/// gpui cannot animate a shadow, so the glow is a slightly larger circle
/// behind the core whose opacity pulses.
fn room_presence_dot(
    bot_id: &str,
    live: gpui::Hsla,
    run: f32,
    awaiting: bool,
    aborted: bool,
    row_active: bool,
    t: Tokens,
    reduced: bool,
    fade_moving: bool,
) -> AnyElement {
    let ring = c(if row_active { t.surface } else { t.window });
    let core = presence_core_color(t, live, run, awaiting, aborted);
    let breathe = !reduced && run > 0.005 && !awaiting && !aborted;
    // Hang the 12px ring at the same bottom-right as before; the 16px halo
    // extends 2px past it, so the wrapper sits 2px further out.
    let outset = (PRESENCE_HALO - PRESENCE_RING) / 2. + 1.;
    let halo = if breathe {
        let id = ElementId::Name(format!("bot-room-presence-pulse-{bot_id}").into());
        div()
            .absolute()
            .inset_0()
            .rounded_full()
            .bg(live)
            .with_animation(
                id,
                gpui::Animation::new(crate::motion::PULSE)
                    .repeat()
                    .with_easing(gpui::pulsating_between(PRESENCE_HALO_LO, PRESENCE_HALO_HI)),
                move |el, delta| el.opacity(presence_halo_opacity(delta, run)),
            )
            .into_any_element()
    } else {
        div().into_any_element()
    };
    let mut badge = div()
        .absolute()
        .bottom(zpx(-outset))
        .right(zpx(-outset))
        .size(zpx(PRESENCE_HALO))
        .flex()
        .items_center()
        .justify_center()
        .child(halo)
        .child(
            div()
                .relative()
                .size(zpx(PRESENCE_RING))
                .rounded_full()
                .bg(ring)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(zpx(PRESENCE_CORE)).rounded_full().bg(core)),
        );
    if fade_moving {
        badge = badge.child(
            gpui::canvas(
                |_, _, _| (),
                |_, _, window, _| {
                    window.request_animation_frame();
                },
            )
            .absolute()
            .size(px(0.)),
        );
    }
    badge.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_takes_the_first_line_and_marks_engine_clipping() {
        assert_eq!(bot_preview_line("\n  hello\nworld"), "hello");
        assert_eq!(bot_preview_line("short"), "short");
        let clipped = "x".repeat(80);
        assert_eq!(bot_preview_line(&clipped), format!("{clipped}…"));
    }

    #[test]
    fn preview_shows_markdown_content_without_source_markers() {
        assert_eq!(
            bot_preview_line("## Recent Prabowo news\n\nDetails"),
            "Recent Prabowo news"
        );
        assert_eq!(bot_preview_line("created **Scout**"), "created Scout");
        assert_eq!(
            bot_preview_line("- [Source](https://example.com) and `code`"),
            "Source and code"
        );
        assert_eq!(bot_preview_line("---"), "");
    }

    #[test]
    fn room_rank_floats_waiting_then_running() {
        assert!(
            bot_room_rank(DisplayStatus::AwaitingInput) < bot_room_rank(DisplayStatus::Running)
        );
        assert!(bot_room_rank(DisplayStatus::Running) < bot_room_rank(DisplayStatus::Idle));
    }

    #[test]
    fn presence_halo_settles_with_the_run_instead_of_snapping() {
        assert_eq!(presence_halo_opacity(0.7, 1.0), 0.7);
        assert_eq!(presence_halo_opacity(0.7, 0.0), 0.0);
        let mid = presence_halo_opacity(1.0, 0.5);
        assert!(mid > 0.4 && mid < 0.6);
    }

    #[test]
    fn mode_swap_is_directional_interruptible_and_respects_reduced_motion() {
        let t0 = std::time::Instant::now();
        let mut swap = BotModeSwap::default();
        assert!(swap.frame(BotModelMode::Ink, t0, false).is_none());

        // Forward: Ink -> CustomMedia enters from +x and exits to -x.
        swap.start(BotModelMode::Ink, BotModelMode::CustomMedia, t0, false);
        let (prev, start) = swap
            .frame(BotModelMode::CustomMedia, t0, false)
            .expect("swap active at t0");
        assert_eq!(prev, BotModelMode::Ink);
        assert_eq!(start.in_opacity, 0.);
        assert_eq!(start.in_stage_x, STAGE_SWAP_TRAVEL);
        assert_eq!(start.in_body_x, BODY_SWAP_TRAVEL);
        assert_eq!(start.out_opacity, 1.);
        assert_eq!(start.ink_presence, 1.);

        let mid = t0 + std::time::Duration::from_millis(80);
        let (_, mid_frame) = swap
            .frame(BotModelMode::CustomMedia, mid, false)
            .expect("swap active mid-flight");
        assert!(mid_frame.in_opacity > 0. && mid_frame.in_opacity < 1.);
        assert!(mid_frame.in_stage_x > 0. && mid_frame.in_stage_x < STAGE_SWAP_TRAVEL);
        assert!(mid_frame.out_stage_x < 0.);

        // Interrupting mid-flight reverses with zero opacity or position discontinuity.
        swap.start(
            BotModelMode::CustomMedia,
            BotModelMode::Ink,
            mid,
            false,
        );
        let (rev_prev, rev_frame) = swap
            .frame(BotModelMode::Ink, mid, false)
            .expect("reversed swap active");
        assert_eq!(rev_prev, BotModelMode::CustomMedia);
        assert!((rev_frame.in_opacity - mid_frame.out_opacity).abs() < 1e-5);
        assert!((rev_frame.out_opacity - mid_frame.in_opacity).abs() < 1e-5);
        assert!((rev_frame.in_stage_x - mid_frame.out_stage_x).abs() < 1e-4);
        assert!((rev_frame.out_stage_x - mid_frame.in_stage_x).abs() < 1e-4);

        // Reduced motion cuts immediately.
        assert!(swap.frame(BotModelMode::Ink, mid, true).is_none());
        let done = mid + MODE_SWAP_DURATION;
        assert!(swap.frame(BotModelMode::Ink, done, false).is_none());
    }
}
