//! Keel Bots UI: a messaging inbox (pinned lab chat, then coworker threads), the DM
//! header and empty thread, the built-in Dr. Keelee creator, and the split-studio Bot
//! Customizer modal (name, color, attire, eyes, hair, mustache, size).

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
use super::tooltip::TooltipExt;
use super::{KeelWindow, drag_region, menu_action, menu_separator, sidebar_menu_at};
use crate::teammate_avatar::{BotMood, render_bot_avatar, render_bot_stage};
use crate::hover_fade::{Fade, HoverFadeExt, reveal_on_hover};
use crate::icons::Icon;
use crate::style::{KeelStyled, c, r_lg, r_md, r_xl, zpx};

const DM_HEADER_AVATAR_SIZE: f32 = 48.;
const DM_HEADER_TOP_PAD: f32 = 9.;
const DM_HEADER_NAME_GAP: f32 = 4.;
const DM_HEADER_NAME_H: f32 = 18.;
const DM_HEADER_ACTIVITY_GAP: f32 = 4.;
const DM_HEADER_ACTIVITY_H: f32 = 21.;
const DM_HEADER_BOTTOM_PAD: f32 = 10.;
const TEAM_AVATAR_SIZE: f32 = 42.;
const TEAM_AVATAR_TINT: f32 = 0.14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivityTone {
    Active,
    Failed,
}

fn dm_activity_parts(label: &str) -> (ActivityTone, Option<&'static str>, &str) {
    if let Some(rest) = label.strip_prefix("Failed · ") {
        (ActivityTone::Failed, Some("Failed"), rest)
    } else if let Some(rest) = label
        .strip_prefix("Last step · ")
        .or_else(|| label.strip_prefix("Mid step · "))
        .or_else(|| label.strip_prefix("Current step · "))
    {
        (ActivityTone::Active, None, rest)
    } else {
        (ActivityTone::Active, None, label)
    }
}

pub(super) fn contact_about_text(bot: &Bot) -> Option<String> {
    let about = bot.tagline.trim();
    (!about.is_empty()).then(|| about.to_owned())
}

fn teammate_brief(bot: &Bot) -> Option<String> {
    let brief = bot.tagline.split_whitespace().collect::<Vec<_>>().join(" ");
    (!brief.is_empty()).then_some(brief)
}

// Leave room for the shoulders at the narrow lower edge of a circular frame.
fn framed_avatar_size(diameter: f32, custom_image: bool) -> f32 {
    if custom_image {
        diameter
    } else {
        (diameter * 0.84).round()
    }
}

pub(super) fn dm_header_height() -> gpui::Pixels {
    zpx(DM_HEADER_TOP_PAD
        + DM_HEADER_AVATAR_SIZE
        + DM_HEADER_NAME_GAP
        + DM_HEADER_NAME_H
        + DM_HEADER_ACTIVITY_GAP
        + DM_HEADER_ACTIVITY_H
        + DM_HEADER_BOTTOM_PAD)
}

/// Keep the initial message and Find hits cleanly below the floating portrait and name.
pub(super) fn dm_transcript_header_clearance() -> gpui::Pixels {
    dm_header_height()
}

/// Soft Apple Messages-style scroll-edge feather behind the floating contact header.
/// Messages dissolve cleanly underneath with zero hard toolbar divider.
fn dm_header_scroll_fade(t: Tokens) -> gpui::Div {
    let canvas = c(t.window);
    let solid_h = dm_header_height() - zpx(DM_HEADER_BOTTOM_PAD + 12.);
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(dm_header_height() + zpx(18.))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(solid_h)
                .bg(gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(canvas.opacity(1.0), 0.),
                    gpui::linear_color_stop(canvas.opacity(0.94), 1.),
                )),
        )
        .child(
            div()
                .absolute()
                .top(solid_h)
                .bottom_0()
                .left_0()
                .right_0()
                .bg(gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(canvas.opacity(0.94), 0.),
                    gpui::linear_color_stop(canvas.opacity(0.), 1.),
                )),
        )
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

#[derive(Clone, Copy, PartialEq)]
enum PortraitGroup {
    Appearance,
    Features,
    Details,
}

/// Active state for the Bot Customization modal.
pub(super) struct CustomizeDraft {
    group: PortraitGroup,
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

/// Window-local state for Keel Bots.
pub(super) struct BotsUi {
    data_dir: PathBuf,
    pub(super) store: BotsStore,
    /// Shared chat -> participating teammate IDs and pending approval state.
    pub(super) active: HashMap<String, Vec<(String, bool)>>,
    pub(super) pending_starter: Option<String>,
    open_failed: bool,
    pub(super) selected_bot: Option<String>,
    pub(super) right_pane_gen: u64,
    pub(super) page_scroll: ScrollHandle,
    pub(super) card_menu_bot: Option<String>,
    pub(super) card_menu_owner: Option<String>,
    pub(super) customize: Option<CustomizeDraft>,
    pub(super) customize_open: bool,
    pub(super) customize_leaving: Option<u64>,
    pub(super) customize_gen: u64,
    pub(super) customize_fx: crate::motion::Presence,
    pub(super) show_header_menu: bool,
    pub(super) confirming_delete: Option<String>,
    pub(super) delete_gen: u64,
    pub(super) delete_leaving: Option<(u64, String)>,
    pub(super) info_bot: Option<String>,
    pub(super) info_notes_bot: Option<String>,
    pub(super) info_instructions_open: bool,
    pub(super) info_instructions_fold: Option<crate::motion::FoldMotion>,
    pub(super) info_gen: u64,
    pub(super) info_leaving: Option<(u64, String)>,
    info_instructions: bool,
    notes: Vec<String>,
    editing_note: Option<(String, Entity<InputState>)>,
    pub(super) info_scroll: ScrollHandle,
    pub(super) info_copied_at: Option<std::time::Instant>,
    pub(super) info_id_copied_at: Option<(String, std::time::Instant)>,
    header_activity_fx: crate::motion::Presence,
    header_activity_last: Option<(String, String)>,
    header_activity_prev: Option<(String, std::time::Instant)>,
    header_activity_seq: u64,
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
            pending_starter: None,
            open_failed: false,
            selected_bot: None,
            right_pane_gen: 0,
            page_scroll: ScrollHandle::new(),
            card_menu_bot: None,
            card_menu_owner: None,
            customize: None,
            customize_open: false,
            customize_leaving: None,
            customize_gen: 0,
            customize_fx: crate::motion::studio_modal_presence(),
            show_header_menu: false,
            confirming_delete: None,
            delete_gen: 0,
            delete_leaving: None,
            info_bot: None,
            info_notes_bot: None,
            info_instructions_open: false,
            info_instructions_fold: None,
            info_gen: 0,
            info_leaving: None,
            info_instructions: false,
            notes: Vec::new(),
            editing_note: None,
            info_scroll: ScrollHandle::new(),
            info_copied_at: None,
            info_id_copied_at: None,
            header_activity_fx: crate::motion::activity_pill_presence(),
            header_activity_last: None,
            header_activity_prev: None,
            header_activity_seq: 0,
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
    portrait: InkPortrait,
    apply: fn(&mut InkPortrait, T),
    interactive: bool,
    t: Tokens,
    cx: &mut Context<KeelWindow>,
) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(zpx(51.))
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
                    let mut preview = portrait;
                    apply(&mut preview, value);
                    div()
                        .id(ElementId::Name(format!("ink-portrait-{title}-{label}-{interactive}").into()))
                        .h(zpx(62.))
                        .min_w(zpx(52.))
                        .px(zpx(2.))
                        .border_1()
                        .border_color(c(if selected { t.accent } else { t.border }))
                        .bg(c(t.surface))
                        .rounded(r_md())
                        .flex_none()
                        .flex()
                        .items_center()
                        .flex_col()
                        .justify_center()
                        .text_size(zpx(10.))
                        .line_height(zpx(15.))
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
                                        d.pop_at = Some(Instant::now());
                                        cx.notify();
                                    }
                                }))
                        })
                        .child(crate::teammate_avatar::feature_preview(preview, title, t))
                        .child(label)
                })),
        )
}

fn render_ink_controls(
    group: PortraitGroup,
    portrait: InkPortrait,
    interactive: bool,
    t: Tokens,
    cx: &mut Context<KeelWindow>,
) -> gpui::Div {
    macro_rules! row {
        ($label:literal, $value:ident, $trait:ident) => {
            ink_row(
                $label, $value::ALL, $value::label, portrait.$trait, portrait,
                |p, v| p.$trait = v, interactive, t, cx,
            )
        };
    }
    let rows = div().flex().flex_col().gap_2();
    match group {
        PortraitGroup::Appearance => rows
            .child(row!("Face", InkFace, face))
            .child(row!("Hair", InkHair, hair))
            .child(row!("Tone", InkTone, tone)),
        PortraitGroup::Features => rows
            .child(row!("Eyes", InkEyes, eyes))
            .child(row!("Nose", InkNose, nose))
            .child(row!("Mouth", InkMouth, mouth)),
        PortraitGroup::Details => rows
            .child(row!("Glasses", InkGlasses, glasses))
            .child(row!("Beard", InkBeard, beard))
            .child(row!("Collar", InkCollar, collar)),
    }
}

fn input_value(input: &Entity<InputState>, cx: &Context<KeelWindow>) -> String {
    input.read(cx).value().to_string()
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

fn format_bot_created_date(created_at: u64, builtin: bool) -> String {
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
                "{} {}, {}",
                MONTHS.get(tm.tm_mon as usize).copied().unwrap_or("Jan"),
                tm.tm_mday,
                1900 + tm.tm_year
            );
        }
    }
    format!("{secs}")
}

fn short_bot_id(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    if chars.len() <= 18 {
        return id.to_string();
    }
    let head: String = chars[..8].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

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

fn matching_team_rooms(
    store: &BotsStore,
    searching: bool,
    matches_query: impl Fn(&Bot) -> bool,
) -> Vec<Bot> {
    // The registry appends newly created teammates and keeps everyone else's
    // position. Share this order between the visible roster and keyboard nav.
    store
        .bots
        .iter()
        .filter(|bot| !bot.is_creator() || searching)
        .filter(|bot| !searching || matches_query(bot))
        .cloned()
        .collect()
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

    /// The message preview is separate from the teammate’s persistent brief.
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
        if !bot.tagline.trim().is_empty() {
            return String::new();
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

    pub(super) fn open_bots_page(&mut self, cx: &mut Context<Self>) {
        let id = self
            .sidebar_history
            .last_bot
            .as_deref()
            .and_then(|id| self.bots.store.by_id(id))
            .map(|bot| bot.id.clone())
            .unwrap_or_else(|| DR_KEELEE_ID.to_owned());
        self.open_bot(&id, cx);
    }

    pub(super) fn show_teammate_starters(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.enter_main_page(super::main_route::MainPage::Bots);
        self.bots.right_pane_gen = self.bots.right_pane_gen.wrapping_add(1);
        cx.notify();
    }

    // Only apply a template once Dr. Keelee's own composer has been restored.
    pub(super) fn apply_teammate_starter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bots.pending_starter.is_none() || !self.active_bot().is_some_and(Bot::is_creator) {
            return;
        }
        if let Some(prompt) = self.bots.pending_starter.take() {
            self.composer.update(cx, |s, cx| {
                let end = s.value().len();
                s.set_selected_range(end..end, cx);
                s.insert(
                    if end == 0 {
                        prompt
                    } else {
                        format!("\n{prompt}")
                    },
                    window,
                    cx,
                );
                s.focus(window, cx);
            });
        }
    }

    /// Select and open a bot's continuous 1:1 DM thread in the main pane.
    pub(super) fn open_bot(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        let prev_selected = self.bots.selected_bot.clone();
        self.close_menus(cx);
        self.enter_main_page(crate::view::main_route::MainPage::Bots);
        if prev_selected.as_deref() != Some(bot_id) {
            self.bots.right_pane_gen = self.bots.right_pane_gen.wrapping_add(1);
        }
        self.bots.selected_bot = Some(bot_id.to_string());
        self.bots.open_failed = false;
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
            self.bots.open_failed = true;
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
                let selected = this.main_page() == super::main_route::MainPage::Bots
                    && this.bots.selected_bot.as_deref() == Some(id.as_str());
                if let Ok(val) = res
                    && let Ok(bot) = serde_json::from_value::<Bot>(val["bot"].clone())
                    && bot.id == id
                    && let Some(cid) = val["chat_id"].as_str()
                    && bot.chat_id.as_deref() == Some(cid)
                    && let Some(slot) = this.bots.store.by_id_mut(&id)
                {
                    *slot = bot;
                    if selected {
                        this.state.open_or_focus_tab(cid);
                    }
                } else if selected {
                    this.bots.open_failed = true;
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Clear/reset a bot's 1:1 DM thread to a fresh conversation.
    pub(super) fn reset_bot_chat(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self
            .bots
            .store
            .by_id(bot_id)
            .and_then(|bot| bot.chat_id.as_ref())
            .and_then(|id| self.state.chats.get(id))
        else {
            return;
        };
        self.replace_bot_chat(bot_id, chat.harness.clone(), chat.model.clone(), cx);
    }

    fn replace_bot_chat(
        &mut self,
        bot_id: &str,
        harness: String,
        model: String,
        cx: &mut Context<Self>,
    ) {
        self.bots.show_header_menu = false;
        let Some(client) = self.client.clone() else {
            return;
        };
        let id = bot_id.to_string();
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
                let still_open = match this.main_route() {
                    super::main_route::MainRoute::Bots => {
                        this.bots.selected_bot.as_ref() == Some(&id)
                    }
                    super::main_route::MainRoute::BotChat => {
                        this.active_bot().is_some_and(|bot| bot.id == id)
                    }
                    _ => false,
                };
                if let Ok(val) = res {
                    if let Ok(bot) = serde_json::from_value::<Bot>(val["bot"].clone()) {
                        if let Some(slot) = this.bots.store.by_id_mut(&bot.id) {
                            *slot = bot;
                        }
                    }
                    if still_open && let Some(cid) = val["chat_id"].as_str() {
                        this.state.open_or_focus_tab(cid);
                    }
                } else {
                    this.report(
                        "Couldn’t start a new conversation",
                        "Finish any active turn and check that the agent is installed.",
                    );
                }
                cx.notify();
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
            group: PortraitGroup::Appearance,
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
        self.bots
            .customize_fx
            .set(true, std::time::Instant::now(), self.reduced());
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
            let reduced = self.reduced();
            self.bots
                .customize_fx
                .set(false, std::time::Instant::now(), reduced);
            if reduced {
                self.bots.customize_leaving = None;
                self.bots.customize = None;
                cx.notify();
                return;
            }
            let m_gen = self.bots.customize_gen;
            self.bots.customize_leaving = Some(m_gen);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::STUDIO_MODAL_OUT + std::time::Duration::from_millis(30))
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

    /// The visible direct conversation, not merely the last subscribed chat.
    /// In particular the selected inbox row may already have changed while
    /// its new subscription and draft are still being installed.
    pub(super) fn current_dm_header_bot(&self) -> Option<&Bot> {
        use super::main_route::MainRoute;
        let bot = self.active_bot()?;
        let chat = bot.chat_id.as_deref()?;
        if self.state.active_tab.as_deref() != Some(chat)
            || !self.state.chats.get(chat).is_some_and(|row| !row.tombstoned)
        {
            return None;
        }
        match self.main_route() {
            MainRoute::BotChat => Some(bot),
            MainRoute::Bots if self.bots.selected_bot.as_deref() == Some(bot.id.as_str()) => Some(bot),
            _ => None,
        }
    }

    /// Timers, tab changes and click delivery need not be in the same frame.
    /// Do not let a retained control open another teammate's history.
    fn open_history_from_contact(
        &mut self,
        id: &str,
        shared: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.teammate_workbench_covers_titlebar()
            && self.current_dm_header_bot().is_some_and(|bot| bot.id == id)
        {
            self.open_dm_history(shared, window, cx);
        }
    }

    /// Compact contact header for an active bot DM. Aligns flush with
    /// `HEADER_HEIGHT`, keeps the short role description unobstructed beneath
    /// the name, and opens Teammate Info on click.
    fn render_bot_header(
        &mut self,
        bot: &Bot,
        welcome: bool,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use super::tooltip::TooltipExt;
        let titlebar_h = crate::style::HEADER_HEIGHT;
        let reduced = self.reduced();
        let bound = self.current_dm_header_bot().is_some_and(|owner| owner.id == bot.id);

        // Empty DMs showcase the full portrait and role description on the welcome canvas.
        if welcome {
            if bound {
                self.bots.header_activity_fx.cut();
                self.bots.header_activity_last = None;
                self.bots.header_activity_prev = None;
            }
            return div()
                .id("bot-dm-header")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(titlebar_h)
                .flex()
                .flex_row()
                .items_center()
                .child(drag_region("bot-header-drag"))
                .when(!bound && !self.teammate_workbench_covers_titlebar(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .pr(zpx(8.))
                            .child(self.render_dm_header_actions(bot, false, t, cx)),
                    )
                })
                .into_any_element();
        }

        let status = self.bot_display_status(bot);
        let mood = match status {
            DisplayStatus::Running => BotMood::Working,
            DisplayStatus::AwaitingInput => BotMood::Awaiting,
            _ => BotMood::Idle,
        };
        let avatar_path = self.bot_avatar_path(bot);
        let accent = c(bot.appearance.color.accent_rgba());
        let brief = teammate_brief(bot);
        let live_activity = bound.then(|| self.dm_progress_label()).flatten();
        let now = std::time::Instant::now();
        let (activity_shown, activity_look, activity_leaving, activity_swap) = if bound {
            if self
                .bots
                .header_activity_last
                .as_ref()
                .is_some_and(|(id, _)| id != &bot.id)
            {
                self.bots.header_activity_fx.cut();
                self.bots.header_activity_last = None;
                self.bots.header_activity_prev = None;
            }
            let was_shown = self.bots.header_activity_fx.shown();
            if let Some(label) = live_activity.as_ref() {
                let prev_label = self
                    .bots
                    .header_activity_last
                    .as_ref()
                    .map(|(_, prev)| prev.clone());
                if prev_label.as_deref() != Some(label.as_str()) {
                    self.bots.header_activity_seq =
                        self.bots.header_activity_seq.wrapping_add(1);
                    if was_shown && !reduced {
                        if let Some(old) = prev_label {
                            self.bots.header_activity_prev = Some((old, now));
                        }
                    } else {
                        self.bots.header_activity_prev = None;
                    }
                    self.bots.header_activity_last = Some((bot.id.clone(), label.clone()));
                }
                self.bots.header_activity_fx.set(true, now, reduced);
            } else {
                self.bots.header_activity_fx.set(false, now, reduced);
                self.bots.header_activity_prev = None;
                if !self.bots.header_activity_fx.mounted(now) {
                    self.bots.header_activity_last = None;
                }
            }
            let swap_state = self.bots.header_activity_prev.clone().and_then(|(old, at)| {
                if reduced {
                    return None;
                }
                let frame = crate::motion::activity_text_swap_frame(now.saturating_duration_since(at));
                if frame.4 {
                    Some((old, frame))
                } else {
                    None
                }
            });
            if swap_state.is_none() {
                self.bots.header_activity_prev = None;
            }
            if !reduced
                && (self.bots.header_activity_fx.animating(now) || swap_state.is_some())
            {
                window.request_animation_frame();
            }
            let look = if reduced {
                if self.bots.header_activity_fx.shown() {
                    crate::motion::Look::REST
                } else {
                    crate::motion::Look {
                        opacity: 0.,
                        dy: 0.,
                        scale: 1.,
                    }
                }
            } else {
                self.bots.header_activity_fx.look_at(now)
            };
            let shown = self
                .bots
                .header_activity_fx
                .mounted(now)
                .then(|| {
                    self.bots
                        .header_activity_last
                        .as_ref()
                        .map(|(_, label)| label.clone())
                })
                .flatten();
            (
                shown,
                look,
                self.bots.header_activity_fx.leaving(now),
                swap_state,
            )
        } else {
            (None, crate::motion::Look::REST, false, None)
        };

        let info_id = bot.id.clone();
        let pill_info_id = bot.id.clone();
        let tip_text = match live_activity.as_ref().or(brief.as_ref()) {
            Some(desc) => format!("{} — {desc}", bot.name),
            None => format!("Contact info for {}", bot.name),
        };
        // Keep warning/aborted badges, omit the dot while actively working.
        let dot_color = match status {
            DisplayStatus::AwaitingInput => Some(c(t.warning)),
            DisplayStatus::Aborted => Some(c(t.danger)),
            DisplayStatus::Running | DisplayStatus::Idle | DisplayStatus::Unknown => None,
        };
        let portrait = div()
            .relative()
            .flex_none()
            .size(zpx(DM_HEADER_AVATAR_SIZE))
            .child(
                div()
                    .size_full()
                    .rounded_full()
                    .bg(c(t.window))
                    .child(
                        div()
                            .size_full()
                            .rounded_full()
                            .bg(accent.opacity(TEAM_AVATAR_TINT))
                            .border_1()
                            .border_color(accent.opacity(0.28))
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .child(render_bot_avatar(
                                &bot.id,
                                bot.appearance,
                                avatar_path.as_deref(),
                                bot.is_creator(),
                                mood,
                                framed_avatar_size(DM_HEADER_AVATAR_SIZE, avatar_path.is_some()),
                                self.clock_epoch,
                                t,
                                reduced,
                            )),
                    ),
            )
            .when_some(dot_color, |d, color| {
                let core = div().size(zpx(7.5)).rounded_full().bg(color);
                d.child(
                    div()
                        .absolute()
                        .bottom(zpx(0.5))
                        .right(zpx(0.5))
                        .size(zpx(12.5))
                        .rounded_full()
                        .bg(c(t.window))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if status == DisplayStatus::Running && !reduced {
                            core.with_animation(
                                ElementId::Name(format!("dm-hdr-pulse-{}", bot.id).into()),
                                gpui::Animation::new(crate::motion::PULSE)
                                    .repeat()
                                    .with_easing(gpui::pulsating_between(0.4, 1.0)),
                                |el, v| el.opacity(v),
                            )
                            .into_any_element()
                        } else {
                            core.into_any_element()
                        }),
                )
            });

        let identity = div()
            .id("dm-contact-identity")
            .role(gpui::Role::Button)
            .aria_label(format!("Contact info for {}", bot.name))
            .focusable()
            .tab_stop(true)
            .max_w(zpx(240.))
            .px(zpx(12.))
            .py(zpx(3.))
            .rounded(zpx(14.))
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            .keel_tooltip(move |_, cx| {
                cx.new(|_| super::tooltip::Tip::new(tip_text.clone(), t)).into()
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if this.current_dm_header_bot().is_some_and(|owner| owner.id == info_id) {
                    this.toggle_dm_contact_info(window, cx);
                } else {
                    this.open_bot_info(&info_id, cx);
                }
            }))
            .flex()
            .flex_col()
            .items_center()
            .gap(zpx(DM_HEADER_NAME_GAP))
            .child(portrait)
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(zpx(13.5))
                    .line_height(zpx(DM_HEADER_NAME_H))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .child(bot.name.clone()),
            );

        let dark = super::controls::is_dark(t);
        let activity_pill = activity_shown.map(|label| {
            let (tone, prefix, detail) = dm_activity_parts(&label);
            let is_failed = tone == ActivityTone::Failed;
            let (border_col, tint_bg) = if is_failed {
                (
                    c(t.danger).opacity(0.38),
                    c(t.danger).opacity(if dark { 0.11 } else { 0.09 }),
                )
            } else {
                (
                    c(t.text).opacity(if dark { 0.15 } else { 0.13 }),
                    c(t.text).opacity(if dark { 0.035 } else { 0.028 }),
                )
            };
            let render_label_row = |text: &str| {
                let (_, pfx, body) = dm_activity_parts(text);
                let mut row = div()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(4.));
                if let Some(tag) = pfx {
                    row = row
                        .child(
                            div()
                                .flex_none()
                                .text_size(zpx(11.))
                                .line_height(zpx(14.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.danger))
                                .child(tag),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(zpx(11.))
                                .line_height(zpx(14.))
                                .text_color(c(t.text_faint))
                                .child("·"),
                        );
                }
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(zpx(11.))
                        .line_height(zpx(14.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(if is_failed && pfx.is_some() {
                            t.text_muted
                        } else {
                            t.text
                        }))
                        .child(body.to_owned()),
                )
            };
            let text_slot: AnyElement = if let Some((old_label, (out_op, out_dy, in_op, in_dy, _))) =
                activity_swap
            {
                let mut stack = div()
                    .relative()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .relative()
                            .top(zpx(in_dy))
                            .opacity(in_op)
                            .min_w_0()
                            .flex()
                            .items_center()
                            .child(render_label_row(&label)),
                    );
                if out_op > 0.01 {
                    stack = stack.child(
                        div()
                            .absolute()
                            .inset_0()
                            .top(zpx(out_dy))
                            .opacity(out_op)
                            .flex()
                            .items_center()
                            .child(render_label_row(&old_label)),
                    );
                }
                stack.into_any_element()
            } else {
                render_label_row(&label).into_any_element()
            };
            let shimmer_el = (!is_failed).then(|| {
                let (body_peak, edge_glint) = if dark {
                    (gpui::white().opacity(0.15), gpui::white().opacity(0.63))
                } else {
                    (c(t.text).opacity(0.105), c(t.text).opacity(0.42))
                };
                crate::motion::activity_pill_shimmer(
                    ElementId::Name(format!("dm-act-shimmer-{}", bot.id).into()),
                    body_peak,
                    edge_glint,
                    reduced,
                )
            });
            let pill_tip = if prefix.is_some() {
                label.clone()
            } else {
                detail.to_owned()
            };
            let mut pill = div()
                .id("dm-header-activity-pill")
                .relative()
                .h(zpx(DM_HEADER_ACTIVITY_H))
                .max_w(zpx(300.))
                .rounded_full()
                // Opaque floating base prevents scrolled chat bubbles from bleeding through.
                .bg(c(t.floating))
                .border_1()
                .border_color(border_col)
                .shadow(crate::style::elevation_control(t))
                .overflow_hidden()
                .flex()
                .flex_row()
                .items_center()
                .child(div().absolute().inset_0().bg(tint_bg))
                .children(shimmer_el)
                .child(
                    div()
                        .relative()
                        .min_w_0()
                        .px(zpx(11.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(6.))
                        .when(is_failed, |d| {
                            d.child(
                                div()
                                    .size(zpx(5.5))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(c(t.danger)),
                            )
                        })
                        .child(text_slot),
                );
            if !activity_leaving {
                pill = pill
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| super::tooltip::Tip::new(pill_tip.clone(), t))
                            .into()
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if this
                            .current_dm_header_bot()
                            .is_some_and(|owner| owner.id == pill_info_id)
                        {
                            this.toggle_dm_contact_info(window, cx);
                        } else {
                            this.open_bot_info(&pill_info_id, cx);
                        }
                    }));
            }
            div()
                .relative()
                .top(zpx(activity_look.dy))
                .opacity(activity_look.opacity)
                .flex()
                .justify_center()
                .child(pill)
        });

        div()
            .id("bot-dm-header")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(dm_header_height() + zpx(18.))
            .flex()
            .flex_col()
            .items_center()
            .child(dm_header_scroll_fade(t))
            .child(
                drag_region("bot-header-drag")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(titlebar_h),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .pt(zpx(DM_HEADER_TOP_PAD - 3.))
                    .px(zpx(96.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(zpx(DM_HEADER_ACTIVITY_GAP))
                    .child(identity)
                    .child(
                        div()
                            .h(zpx(DM_HEADER_ACTIVITY_H))
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(activity_pill),
                    ),
            )
            .when(!bound && !self.teammate_workbench_covers_titlebar(), |d| {
                d.child(
                    div()
                        .absolute()
                        .top((titlebar_h - zpx(26.)) * 0.5)
                        .right(zpx(8.))
                        .child(self.render_dm_header_actions(bot, false, t, cx)),
                )
            })
            .into_any_element()
    }

    /// Shared chrome for the Team inbox and a standalone teammate conversation.
    /// The window places these controls immediately before the right panel toggle.
    pub(super) fn render_dm_header_actions(
        &mut self,
        bot: &Bot,
        bound: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use super::tooltip::TooltipExt;
        let reduced = self.reduced();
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
                        .child("Contact info")
                        .on_click(cx.listener({
                            let id = bot_id_info.clone();
                            move |this, _: &ClickEvent, window, cx| {
                                this.bots.show_header_menu = false;
                                if this.current_dm_header_bot().is_some_and(|b| b.id == id) {
                                    this.open_dm_history(true, window, cx);
                                } else {
                                    this.open_bot_info(&id, cx);
                                }
                            }
                        }))
                        .into_any_element(),
                ];
                if bound {
                    let owner = bot.id.clone();
                    let find = menu_action("bot-menu-find", Icon::Search.el(zpx(14.)), false, t)
                        .role(gpui::Role::MenuItem)
                        .aria_label("Find in conversation")
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(c(t.selected)))
                        .child("Find in conversation")
                        .child(super::menu_hint("⌘F", t))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.open_history_from_contact(&owner, false, window, cx);
                        }))
                        .into_any_element();
                    items.splice(0..0, [find, menu_separator(t).into_any_element()]);
                }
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
                    228.,
                    -204.,
                    32.,
                    leaving,
                    reduced,
                    dismiss,
                    items,
                )
            });

        let owner = bot.id.clone();
        let shared_label = format!("Info & shared with {}", bot.name);
        let shared_visible = self.dm_shared_open()
            && !self.right_panel_open()
            && !self.right_panel_toggling();
        div()
            .id("dm-header-actions")
            .flex_none()
            .flex()
            .items_center()
            .gap(zpx(4.))
            .child(
                div()
                    .relative()
                    .child(
                        super::controls::toggle_icon_button(
                            "bot-header-more-btn", Icon::Ellipsis, menu_open, t,
                        )
                            .focusable()
                            .tab_stop(true)
                            .aria_label("Teammate options")
                            .when(menu_open, |b| b.bg(c(t.selected)))
                            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                            .keel_tooltip(move |_, cx| {
                                cx.new(|_| super::tooltip::Tip::new("Teammate options", t))
                                    .into()
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if this.teammate_workbench_covers_titlebar()
                                    || this.menu_just_dismissed("bot-header-menu")
                                {
                                    return;
                                }
                                this.bots.show_header_menu = !this.bots.show_header_menu;
                                cx.notify();
                            })),
                    )
                    .children(more_menu),
            )
            .when(bound, |d| {
                d.child(
                    super::controls::toggle_icon_button(
                        "dm-shared-btn", Icon::Info, shared_visible, t,
                    )
                        .focusable()
                        .tab_stop(true)
                        .aria_label(shared_label.clone())
                        .when(shared_visible, |b| b.bg(c(t.selected)))
                        .focus_visible(|b| b.shadow(super::controls::settings_focus_outline(t)))
                        .keel_tooltip(move |_, cx| {
                            cx.new(|_| super::tooltip::Tip::new(shared_label.clone(), t)).into()
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            if this.current_dm_header_bot().is_some_and(|b| b.id == owner) {
                                this.toggle_dm_contact_info(window, cx);
                            }
                        })),
                )
            })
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
                                        .max_w(zpx(360.))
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
            .pt(dm_transcript_header_clearance() + zpx(10.))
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
        let group = draft.group;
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
            BotModelMode::Ink => "Choose a feature below",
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
                    .child(section_label("PORTRAIT"))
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
                let tabs = self.render_segmented_control(
                    if interactive { "ink-group" } else { "ink-group-out" },
                    &[
                        ("Appearance", PortraitGroup::Appearance),
                        ("Features", PortraitGroup::Features),
                        ("Details", PortraitGroup::Details),
                    ],
                    group, 100., t, cx, move |this, next, _| {
                        if interactive && let Some(draft) = &mut this.bots.customize {
                            draft.group = next;
                        }
                    },
                );
                let rows = render_ink_controls(group, appearance.portrait, interactive, t, cx);
                div()
                    .flex_none()
                    .w_full()
                    .pt_3p5()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(tabs)
                    .child(
                        div()
                            .id(("bot-ink-controls", interactive as usize))
                            .max_h(zpx(214.))
                            .when(interactive, |d| d.overflow_y_scroll())
                            .when(!interactive, |d| d.overflow_hidden())
                            .pr_1p5()
                            .child(crate::motion::fade_in(
                                rows, ("ink-options", group as usize), reduced || !interactive,
                            )),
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
                        "Choose a look or upload an image or GIF.",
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
            .w(zpx(788.))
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

        if !reduced && self.bots.customize_fx.animating(now) {
            window.request_animation_frame();
        }
        let look = if reduced {
            if leaving {
                return None;
            }
            crate::motion::Look::REST
        } else {
            self.bots.customize_fx.look_at(now)
        };
        let scrim_wash = gpui::Hsla {
            h: 0.,
            s: 0.,
            l: 0.,
            a: crate::motion::MODAL_SCRIM_ALPHA * look.opacity,
        };
        // Keep scrim and card as siblings so the card does not inherit a second fade.
        let mut root = div()
            .id(("bot-cust-scrim", modal_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id(("bot-cust-scrim-wash", modal_gen as usize))
                    .absolute()
                    .inset_0()
                    .bg(scrim_wash)
                    .when(!leaving, |d| {
                        d.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dismiss_bot_customizer(cx);
                        }))
                    }),
            )
            .child(
                div()
                    .relative()
                    .top(zpx(look.dy))
                    .opacity(look.opacity)
                    .max_w(relative(0.94))
                    .flex()
                    .justify_center()
                    .child(card),
            );
        if leaving {
            root = root.child(div().absolute().inset_0().occlude());
        }
        Some(root.into_any_element())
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

    /// The roster lives in the shared sidebar, leaving the whole pane for the DM.
    pub(super) fn render_bots_page(
        &mut self,
        t: Tokens,
        question_dock: super::question::DockFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(bot) = self
            .bots
            .selected_bot
            .as_deref()
            .and_then(|id| self.bots.store.by_id(id).cloned())
        {
            return self.render_dm_session(bot, question_dock, t, window, cx);
        }
        self.render_teammate_creation(t, cx)
    }

    pub(super) fn render_team_sidebar(&mut self, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let has_query = !self.bots_filter.read(cx).value().trim().is_empty();
        let has_teammates = self.bots.store.bots.iter().any(|bot| !bot.is_creator());
        let creator_room = (!has_query).then(|| {
            let creator = self
                .bots
                .store
                .by_id(DR_KEELEE_ID)
                .cloned()
                .unwrap_or_else(Bot::dr_keelee);
            self.render_bot_room(creator, true, t, cx)
        });
        let directory = (has_teammates || has_query).then(|| self.render_bots_directory(t, cx));
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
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
                    .children(creator_room)
                    .when(!has_query && has_teammates, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(zpx(8.))
                                .py(zpx(7.))
                                .child(div().w_full().h(px(1.)).bg(c(t.border).opacity(0.6))),
                        )
                    })
                    .children(directory),
            )
            .into_any_element()
    }

    fn render_teammate_creation(&mut self, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let reduced = self.reduced();
        let creator = self
            .bots
            .store
            .by_id(DR_KEELEE_ID)
            .cloned()
            .unwrap_or_else(Bot::dr_keelee);
        let cluster = std::iter::once(&creator).chain(
            self.bots
                .store
                .bots
                .iter()
                .filter(|bot| !bot.is_creator())
                .take(3),
        );
        let avatars = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .children(cluster.enumerate().map(|(ix, bot)| {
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
            .w_full()
            .max_w(zpx(380.))
            .flex_none()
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
                            .child("Add a teammate"),
                    )
                    .child(
                        div()
                            .t_small()
                            .text_color(c(t.text_muted))
                            .text_center()
                            .child("Describe a role to Dr. Keelee or start with a template."),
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
            )
            .child(self.render_teammate_templates(t, cx));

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
                    .id("team-creation-scroll")
                    .overflow_y_scroll()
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

    pub(super) fn render_teammate_chat(
        &mut self,
        bot: Bot,
        question_dock: super::question::DockFrame,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat_bound = self.current_dm_header_bot().is_some_and(|owner| owner.id == bot.id);
        let hydrated = chat_bound
            && self.chat_stream.is_some()
            && !self.parse_in_flight
            && self.dirty.is_empty();
        let empty_dm = hydrated
            && self.messages.is_empty()
            && self.transcript.items.is_empty()
            && self.queued_sends.count == 0
            && !self.awaiting_first_output
            && !self.dev_live
            && !self.bot_loader_presence.mounted(std::time::Instant::now())
            && self.active_status() != Some(ChatStatus::Running);

        let body: AnyElement = if empty_dm {
            self.render_bot_welcome(bot.clone(), t, cx)
        } else if chat_bound {
            self.render_transcript(t, window, cx).into_any_element()
        } else {
            // Never expose the previous conversation's draft while the DM resolves.
            let id = bot.id.clone();
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(zpx(8.))
                .t_small()
                .text_color(c(t.text_muted))
                .when(self.bots.open_failed, |d| {
                    d.child("Couldn’t open this conversation").child(
                        text_button("bot-open-retry", "Try again", t).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                let starter = this.bots.pending_starter.take();
                                this.open_bot(&id, cx);
                                this.bots.pending_starter = starter;
                            },
                        )),
                    )
                })
                .when(!self.bots.open_failed, |d| d.child("Opening conversation…"))
                .into_any_element()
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
            .child(self.render_bot_header(&bot, empty_dm, t, window, cx));

        if chat_bound && !self.floating_chat_full_view() {
            self.sync_chat_timeline(t, cx);
            let composer = (!question_dock.show_card || question_dock.moving).then(|| {
                let gutter = self.teammate_message_rail(window, false).map(|rail| rail.gutter);
                let composer = self.render_bot_composer(&bot, t, window, cx).into_any_element();
                div()
                    .children(self.render_queued_sends(t, false, gutter))
                    .child(composer)
                    .into_any_element()
            });
            pane = pane.child(self.render_chat_dock(
                question_dock,
                composer,
                false,
                t,
                window,
                cx,
            ));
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
        let brief = teammate_brief(&bot);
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
                            .child("Contact info")
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.bots.card_menu_bot = None;
                                this.open_bot(&id_info, cx);
                                if this.current_dm_header_bot().is_some_and(|b| b.id == id_info) {
                                    this.open_dm_history(true, window, cx);
                                } else {
                                    this.open_bot_info(&id_info, cx);
                                }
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
                        -184.,
                        26.,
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
        let avatar_size = TEAM_AVATAR_SIZE;
        let group = format!("bot-room-{}", bot.id);
        let room_id = format!("bot-room-row-{}", bot.id);
        let (presence_run, presence_fading) = self.bot_presence_run(&bot.id, false, reduced);
        let status_line: Option<(&'static str, gpui::Hsla)> = if awaiting {
            Some(("Waiting for reply", c(t.warning)))
        } else if aborted {
            Some(("Stopped", c(t.danger)))
        } else {
            None
        };
        // True 2-line messaging inbox: live state (sleek `•••` when working) > last message snippet > bio.
        let second_line: Option<(String, gpui::Hsla, gpui::FontWeight)> = if working {
            None
        } else if let Some((label, color)) = status_line {
            Some((label.to_string(), color, gpui::FontWeight::MEDIUM))
        } else if !preview.is_empty() {
            Some((
                preview.clone(),
                c(if has_unread { t.text } else { t.text_muted }),
                if has_unread {
                    gpui::FontWeight::MEDIUM
                } else {
                    gpui::FontWeight::NORMAL
                },
            ))
        } else {
            brief
                .clone()
                .map(|text| (text, c(t.text_muted), gpui::FontWeight::NORMAL))
        };
        let more_btn = (!pinned).then(|| {
            let btn = super::settings::icon_button(
                format!("bot-room-more-btn-{}", bot.id),
                Icon::Ellipsis,
                t,
            )
            .size(zpx(22.))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if this.menu_just_dismissed("bot-card-menu") {
                    return;
                }
                if this.bots.card_menu_bot.as_deref() == Some(menu_toggle_id.as_str()) {
                    this.bots.card_menu_bot = None;
                } else {
                    this.bots.card_menu_owner = Some(menu_toggle_id.clone());
                    this.bots.card_menu_bot = Some(menu_toggle_id.clone());
                }
                cx.notify();
            }));
            if menu_is_open {
                btn.bg(c(t.selected)).into_any_element()
            } else {
                reveal_on_hover(
                    ElementId::Name(format!("bot-room-more-{}", bot.id).into()),
                    group.clone(),
                    0.,
                    1.,
                    btn,
                )
                .into_any_element()
            }
        });
        let time_el: AnyElement = {
            let label = div()
                .tabular_figures()
                .t_caption()
                .text_color(c(if has_unread { t.accent } else { t.text_faint }))
                .child(time);
            if pinned {
                label.into_any_element()
            } else if menu_is_open {
                label.opacity(0.).into_any_element()
            } else {
                reveal_on_hover(
                    ElementId::Name(format!("bot-room-time-{}", bot.id).into()),
                    group.clone(),
                    1.,
                    0.,
                    label,
                )
                .into_any_element()
            }
        };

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
            .flex_none()
            .role(gpui::Role::Button)
            .aria_label(if working {
                format!("{}, working", bot.name)
            } else {
                match &brief {
                    Some(text) => format!("{}, {text}", bot.name),
                    None => bot.name.clone(),
                }
            })
            .aria_selected(active)
            .focusable()
            .tab_stop(true)
            .focus_visible(|d| d.shadow(super::controls::settings_focus_outline(t)))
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
                    .when(awaiting || aborted, |d| {
                        d.child(room_presence_dot(
                            &bot.id,
                            accent,
                            presence_run,
                            awaiting,
                            aborted,
                            active,
                            t,
                            reduced,
                            presence_fading,
                        ))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(zpx(2.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(zpx(13.5))
                                    .line_height(zpx(18.))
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
                                    .relative()
                                    .flex_none()
                                    .min_w(zpx(22.))
                                    .h(zpx(18.))
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .child(time_el)
                                    .when_some(more_btn, |d, btn| {
                                        d.child(
                                            div()
                                                .absolute()
                                                .right(zpx(-2.))
                                                .top(zpx(-2.))
                                                .flex()
                                                .items_center()
                                                .child(btn),
                                        )
                                    }),
                            ),
                    )
                    .when(working || second_line.is_some() || has_unread, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(8.))
                                .child(if working {
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h(zpx(16.))
                                        .flex()
                                        .items_center()
                                        .child(crate::teammate_avatar::render_inline_typing_dots(
                                            self.clock_epoch,
                                            c(t.text_muted),
                                            reduced,
                                        ))
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(zpx(12.))
                                        .line_height(zpx(16.))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .map(|el| match &second_line {
                                            Some((text, color, weight)) => el
                                                .text_color(*color)
                                                .font_weight(*weight)
                                                .child(text.clone()),
                                            None => el,
                                        })
                                        .into_any_element()
                                })
                                .children(unread),
                        )
                    }),
            )
            .children(card_menu.map(|menu| {
                div()
                    .absolute()
                    .top(zpx(6.))
                    .right(zpx(8.))
                    .child(menu)
            }));

        row.into_any_element()
    }

    // The directory, search Enter and previous/next shortcuts share one order.
    pub(super) fn team_rooms(&self, cx: &gpui::App) -> Vec<Bot> {
        let query = self.bots_filter.read(cx).value().to_string();
        let needle = query.trim().to_lowercase();

        matching_team_rooms(
            &self.bots.store,
            !needle.is_empty(),
            |bot| {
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
            },
        )
    }

    fn render_bots_directory(&mut self, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let rooms = self.team_rooms(cx);
        let content: AnyElement = if rooms.is_empty() {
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
                            this.bots_filter
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else {
            let mut list = div().w_full().flex().flex_col().gap(zpx(2.));
            for bot in rooms {
                let creator = bot.is_creator();
                list = list.child(self.render_bot_room(bot, creator, t, cx));
            }
            list.into_any_element()
        };

        content
    }

    fn render_teammate_templates(&mut self, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let starters: [(&'static str, &'static str, &'static str); 3] = [
            (
                "Code Reviewer",
                "Finds bugs and missed edge cases.",
                "Create a PR reviewer teammate who catches bugs, edge cases, and overengineering. Keep reviews concise and skip formatting debates.",
            ),
            (
                "Writing Editor",
                "Edits docs while keeping your voice.",
                "Create a technical writing teammate who tightens prose and cuts filler while keeping my voice.",
            ),
            (
                "Release Buddy",
                "Checks release notes and migrations.",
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
                                    this.open_bot(DR_KEELEE_ID, cx);
                                    this.bots.pending_starter = Some(prompt.clone());
                                    this.apply_teammate_starter(window, cx);
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Ensure private notes are loaded for `bot_id` when shown inside the Contact info side panel.
    pub(super) fn ensure_contact_info_notes(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        if self.bots.info_notes_bot.as_deref() == Some(bot_id) {
            return;
        }
        self.bots.info_gen = self.bots.info_gen.wrapping_add(1);
        self.bots.info_notes_bot = Some(bot_id.to_string());
        self.bots.info_instructions_open = false;
        self.bots.info_instructions_fold = None;
        self.bots.notes.clear();
        self.bots.editing_note = None;
        self.bots.info_copied_at = None;
        self.bots.info_id_copied_at = None;
        self.load_teammate_notes(bot_id.to_string(), None, cx);
    }

    /// Open the fallback Bot Info modal (used only when a teammate has no bound DM yet).
    pub(super) fn open_bot_info(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        if self.bots.store.by_id(bot_id).is_none() {
            return;
        }
        self.close_menus(cx);
        self.bots.info_gen = self.bots.info_gen.wrapping_add(1);
        self.bots.info_bot = Some(bot_id.to_string());
        self.bots.info_notes_bot = Some(bot_id.to_string());
        self.bots.info_instructions = false;
        self.bots.notes.clear();
        self.bots.editing_note = None;
        self.load_teammate_notes(bot_id.to_string(), None, cx);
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

    pub(super) fn load_teammate_notes(&self, id: String, change: Option<(String, Option<String>)>, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let generation = self.bots.info_gen;
        cx.spawn(async move |this, cx| {
            let response = if let Some((expected, replacement)) = change {
                client.call("revise_bot_note", serde_json::json!({
                    "id":id, "expected":expected, "replacement":replacement, "delete":replacement.is_none()
                })).await
            } else {
                client.call("bot_activity", serde_json::json!({"id":id})).await
            };
            let _ = this.update(cx, |this, cx| {
                let owns_notes = this.bots.info_gen == generation
                    && (this.bots.info_bot.as_ref() == Some(&id)
                        || this.bots.info_notes_bot.as_ref() == Some(&id));
                if !owns_notes {
                    return;
                }
                match response {
                    Ok(reply) => {
                        this.bots.notes = reply["notes"].as_array().into_iter().flatten()
                            .filter_map(|note| note.as_str().map(str::to_owned)).collect();
                        this.bots.editing_note = None;
                    }
                    Err(reason) => this.report("Teammate memory unavailable", reason),
                }
                cx.notify();
            });
        }).detach();
    }

    /// Grouped inset Private notes card embedded directly in the Contact info side panel.
    pub(super) fn render_contact_notes_section(
        &self,
        bot: &Bot,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card_bg = super::dm_history::contact_card_bg(t);
        let card_border = super::dm_history::contact_card_border(t);
        let divider = super::dm_history::contact_card_divider(t);

        if self.bots.notes.is_empty() {
            return div()
                .id("contact-notes-empty-card")
                .w_full()
                .flex_none()
                .min_h(zpx(40.))
                .px(zpx(12.))
                .py(zpx(10.))
                .rounded(r_lg())
                .bg(card_bg)
                .border_1()
                .border_color(card_border)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(zpx(10.))
                .keel_tooltip(move |_, cx| {
                    cx.new(|_| {
                        super::tooltip::Tip::new(
                            "Private notes stay local in Keel and leave conversations unchanged.",
                            t,
                        )
                    })
                    .into()
                })
                .child(
                    div()
                        .text_size(zpx(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .child("Private notes"),
                )
                .child(
                    div()
                        .text_size(zpx(11.5))
                        .text_color(c(t.text_faint))
                        .child("None · Keel only"),
                )
                .into_any_element();
        }

        let mut list = div()
            .w_full()
            .rounded(r_lg())
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .overflow_hidden()
            .flex()
            .flex_col();
        for (i, note) in self.bots.notes.iter().enumerate() {
            let original = note.clone();
            let text = note.splitn(3, ' ').nth(2).unwrap_or(note).to_owned();
            let group_name = format!("contact-note-row-{i}");
            let mut row = div()
                .id(("contact-note", i))
                .group(group_name.clone())
                .w_full()
                .px(zpx(12.))
                .py(zpx(10.))
                .flex()
                .flex_col()
                .gap(zpx(6.));
            if let Some((_, input)) = self.bots.editing_note.as_ref().filter(|(key, _)| key == note) {
                input.update(cx, |s, _| {
                    s.set_editor_style(super::editor_style(t));
                });
                let id = bot.id.clone();
                let input = input.clone();
                let key = original.clone();
                let remove_id = id.clone();
                row = row
                    .child(
                        div()
                            .w_full()
                            .px(zpx(8.))
                            .py(zpx(5.))
                            .rounded(r_md())
                            .bg(c(t.input))
                            .border_1()
                            .border_color(c(t.border))
                            .child(input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(zpx(6.))
                            .child(text_button("contact-note-save", "Save", t).on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.load_teammate_notes(
                                        id.clone(),
                                        Some((key.clone(), Some(input_value(&input, cx)))),
                                        cx,
                                    );
                                },
                            )))
                            .child(text_button("contact-note-cancel", "Cancel", t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.bots.editing_note = None;
                                    cx.notify();
                                }),
                            ))
                            .child(text_button("contact-note-delete", "Delete", t).on_click(
                                cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.confirm_delete_bot_note(
                                        remove_id.clone(),
                                        original.clone(),
                                        cx,
                                    );
                                }),
                            )),
                    );
            } else {
                row = row.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_start()
                        .justify_between()
                        .gap(zpx(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(zpx(12.5))
                                .line_height(zpx(17.5))
                                .text_color(c(t.text))
                                .child(text.clone()),
                        )
                        .child(
                            div()
                                .id(("contact-note-edit", i))
                                .role(gpui::Role::Button)
                                .aria_label("Edit private note")
                                .focusable()
                                .tab_stop(true)
                                .flex_none()
                                .px(zpx(6.))
                                .py(zpx(2.))
                                .rounded(zpx(5.))
                                .cursor_pointer()
                                .text_size(zpx(11.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text_muted))
                                .opacity(0.)
                                .group_hover(group_name, |s| s.opacity(1.))
                                .hover(|s| s.text_color(c(t.text)))
                                .hover_fade(c(t.hover), None)
                                .focus_visible(|s| {
                                    s.opacity(1.)
                                        .shadow(super::controls::settings_focus_outline(t))
                                })
                                .child("Edit")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    let input = cx.new(|cx| {
                                        let mut field = InputState::new(window, cx);
                                        field.set_value(text.clone(), window, cx);
                                        field
                                    });
                                    this.bots.editing_note = Some((original.clone(), input));
                                    cx.notify();
                                })),
                        ),
                );
            }
            if i > 0 {
                list = list.child(div().mx(zpx(12.)).h(px(1.)).bg(divider));
            }
            list = list.child(row);
        }

        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(zpx(6.))
            .child(
                div()
                    .w_full()
                    .px(zpx(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(super::dm_history::contact_section_label("Private notes", t))
                    .child(
                        div()
                            .text_size(zpx(10.5))
                            .text_color(c(t.text_faint))
                            .child("Keel only"),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    /// Grouped inset Details card combining collapsible Instructions & guardrails
    /// (with smooth `FoldMotion` chevron rotation) and calm metadata rows.
    pub(super) fn render_contact_details_section(
        &mut self,
        bot: &Bot,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = std::time::Instant::now();
        let reduced = self.reduced();
        let open = self.bots.info_instructions_open;
        let chevron_frac = if reduced {
            if open { 1. } else { 0. }
        } else if let Some(fold) = self.bots.info_instructions_fold.as_mut() {
            fold.start(now);
            let frac = fold.chevron(now);
            if !fold.done(now) {
                window.request_animation_frame();
            } else {
                self.bots.info_instructions_fold = None;
            }
            frac
        } else if open {
            1.
        } else {
            0.
        };

        let card_bg = super::dm_history::contact_card_bg(t);
        let card_border = super::dm_history::contact_card_border(t);
        let divider = super::dm_history::contact_card_divider(t);

        let rules_hint = if !bot.anti_jobs.is_empty() {
            let n = bot.anti_jobs.len();
            Some(format!("{n} rule{}", if n == 1 { "" } else { "s" }))
        } else if !bot.system_prompt.trim().is_empty() {
            Some("Custom".to_string())
        } else {
            None
        };

        let id_copied = self
            .bots
            .info_id_copied_at
            .as_ref()
            .is_some_and(|(copied_id, at)| {
                copied_id == &bot.id && at.elapsed() < std::time::Duration::from_millis(1600)
            });
        let full_id = bot.id.clone();
        let full_id_tip = bot.id.clone();
        let short_id = short_bot_id(&bot.id);
        let full_created_tip = format_bot_created_at(bot.created_at, bot.builtin);
        let short_created = format_bot_created_date(bot.created_at, bot.builtin);

        let disclosure_row = div()
            .id("contact-info-instructions-toggle")
            .role(gpui::Role::Button)
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .w_full()
            .min_h(zpx(40.))
            .px(zpx(12.))
            .py(zpx(9.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(zpx(10.))
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            .child(
                div()
                    .text_size(zpx(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text))
                    .child("Instructions & guardrails"),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .when_some(rules_hint, |d, hint| {
                        d.child(
                            div()
                                .tabular_figures()
                                .text_size(zpx(11.5))
                                .text_color(c(t.text_faint))
                                .child(hint),
                        )
                    })
                    .child(
                        Icon::ChevronDown
                            .el(zpx(12.))
                            .text_color(c(t.text_faint))
                            .with_transformation(gpui::Transformation::rotate(gpui::radians(
                                crate::motion::chevron_radians(chevron_frac),
                            ))),
                    ),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                let opening = !this.bots.info_instructions_open;
                this.bots.info_instructions_open = opening;
                if !this.reduced() {
                    let now = std::time::Instant::now();
                    let fold = match this.bots.info_instructions_fold.as_mut() {
                        Some(existing) if !existing.done(now) => {
                            existing.reverse(now);
                            *existing
                        }
                        _ => crate::motion::FoldMotion::new(opening),
                    };
                    this.bots.info_instructions_fold = Some(fold);
                } else {
                    this.bots.info_instructions_fold = None;
                }
                cx.notify();
            }));

        let kv_row = |label: &'static str, value: String, tip: Option<String>| {
            let row = div()
                .w_full()
                .min_h(zpx(38.))
                .px(zpx(12.))
                .py(zpx(8.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(zpx(12.))
                .child(
                    div()
                        .flex_none()
                        .text_size(zpx(12.5))
                        .text_color(c(t.text_muted))
                        .child(label),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(zpx(12.5))
                        .text_color(c(t.text))
                        .child(value),
                );
            if let Some(tip_text) = tip {
                row.id(format!("contact-detail-{label}"))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| super::tooltip::Tip::new(tip_text.clone(), t)).into()
                    })
                    .into_any_element()
            } else {
                row.into_any_element()
            }
        };

        let id_row = div()
            .id("contact-info-copy-id")
            .role(gpui::Role::Button)
            .aria_label("Copy teammate ID")
            .focusable()
            .tab_stop(true)
            .w_full()
            .min_h(zpx(38.))
            .px(zpx(12.))
            .py(zpx(8.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(zpx(12.))
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
            .keel_tooltip(move |_, cx| {
                cx.new(|_| super::tooltip::Tip::new(format!("Copy {full_id_tip}"), t))
                    .into()
            })
            .child(
                div()
                    .flex_none()
                    .text_size(zpx(12.5))
                    .text_color(c(t.text_muted))
                    .child("ID"),
            )
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(zpx(11.5))
                            .font_family(crate::style::MONO)
                            .text_color(c(if id_copied { t.success } else { t.text_muted }))
                            .child(if id_copied {
                                "Copied".to_string()
                            } else {
                                short_id
                            }),
                    )
                    .child(
                        (if id_copied { Icon::Check } else { Icon::Copy })
                            .el(zpx(12.))
                            .flex_none()
                            .text_color(c(if id_copied { t.success } else { t.text_faint })),
                    ),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let copied = full_id.clone();
                let at = std::time::Instant::now();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
                this.bots.info_id_copied_at = Some((copied.clone(), at));
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1650))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this
                            .bots
                            .info_id_copied_at
                            .as_ref()
                            .is_some_and(|(id, stamp)| id == &copied && *stamp == at)
                        {
                            this.bots.info_id_copied_at = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }));

        let card = div()
            .w_full()
            .rounded(r_lg())
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(disclosure_row)
            .when(open, |d| {
                d.child(
                    div()
                        .px(zpx(12.))
                        .pt(zpx(2.))
                        .pb(zpx(12.))
                        .child(self.teammate_instructions(bot, true, t, cx)),
                )
            })
            .child(div().mx(zpx(12.)).h(px(1.)).bg(divider))
            .child(kv_row(
                "Type",
                if bot.builtin { "Built-in" } else { "Custom" }.into(),
                None,
            ))
            .when(!bot.builtin, |d| {
                d.child(div().mx(zpx(12.)).h(px(1.)).bg(divider))
                    .child(kv_row("Created", short_created, Some(full_created_tip)))
            })
            .child(div().mx(zpx(12.)).h(px(1.)).bg(divider))
            .child(id_row);

        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(zpx(6.))
            .child(
                div()
                    .w_full()
                    .px(zpx(4.))
                    .child(super::dm_history::contact_section_label("Details", t)),
            )
            .child(card)
            .into_any_element()
    }

    fn teammate_overview(&self, bot: &Bot, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let field = |label: &'static str, value: String| {
            div().flex().items_start().gap_3().py_2().t_small()
                .child(div().w(zpx(112.)).flex_none().text_color(c(t.text_muted)).child(label))
                .child(div().flex_1().min_w_0().text_color(c(t.text)).child(value))
        };
        div().w_full().flex_none().flex().flex_col().gap_3()
            .child(div().rounded(r_md()).bg(c(t.surface)).px_3().py_1()
                .child(field("Type", if bot.builtin { "Built-in" } else { "Custom" }.into()))
                .child(field("Conversation", if bot.chat_id.is_some() { "Direct chat" } else { "Not started" }.into()))
                .when(!bot.builtin, |d| d.child(field("Created", format_bot_created_at(bot.created_at, false))))
                .child(field("Teammate ID", bot.id.clone())))
            .child(div().t_small().text_color(c(t.text_muted))
                .child("Recent private notes · Keel only. Editing these notes leaves past conversations and provider history intact."))
            .children(self.bots.notes.iter().enumerate().map(|(i, note)| {
                let original = note.clone();
                let text = note.splitn(3, ' ').nth(2).unwrap_or(note).to_owned();
                let mut row = div().id(("teammate-note", i)).w_full().flex().flex_col().gap_1().py_1().t_small();
                if let Some((_, input)) = self.bots.editing_note.as_ref().filter(|(key, _)| key == note) {
                    let id = bot.id.clone();
                    let input = input.clone();
                    let key = original.clone();
                    let remove_id = id.clone();
                    row = row.child(input.clone()).child(div().flex().gap_2()
                        .child(text_button("note-save", "Save", t).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.load_teammate_notes(id.clone(), Some((key.clone(), Some(input_value(&input, cx)))), cx);
                        })))
                        .child(text_button("note-cancel", "Cancel", t).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.bots.editing_note = None;
                            cx.notify();
                        })))
                        .child(text_button("note-delete", "Delete", t).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.confirm_delete_bot_note(remove_id.clone(), original.clone(), cx);
                        }))));
                } else {
                    row = row.cursor_pointer().child(text.clone()).child(div().t_caption().text_color(c(t.accent)).child("Edit note"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            let input = cx.new(|cx| {
                                let mut field = InputState::new(window, cx);
                                field.set_value(text.clone(), window, cx);
                                field
                            });
                            this.bots.editing_note = Some((original.clone(), input));
                            cx.notify();
                        }));
                }
                row
            }))
            .into_any_element()
    }

    fn teammate_instructions(
        &self,
        bot: &Bot,
        nested_in_card: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let box_bg = if nested_in_card {
            if super::controls::is_dark(t) {
                c(t.window)
            } else {
                c(t.surface)
            }
        } else {
            c(t.surface)
        };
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
            .child(div().t_small().text_color(c(t.text_muted))
                .child("These instructions guide the teammate. Tool access depends on chat permissions and the selected agent’s settings."))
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
                                    .child("System prompt"),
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
                            .bg(box_bg)
                            .border_1()
                            .border_color(c(t.border).opacity(0.65))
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
                                    .child("Guardrails"),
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
                            .bg(box_bg)
                            .border_1()
                            .border_color(c(t.border).opacity(0.65))
                            .t_small()
                            .text_color(c(t.text_muted))
                            .child("No guardrails configured.")
                    } else {
                        div()
                            .w_full()
                            .p(zpx(12.))
                            .rounded(r_md())
                            .bg(box_bg)
                            .border_1()
                            .border_color(c(t.border).opacity(0.65))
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
        let instructions = self.bots.info_instructions;
        let status = match self.bot_display_status(&bot) {
            DisplayStatus::Running => "Working",
            DisplayStatus::AwaitingInput => "Waiting for input",
            DisplayStatus::Aborted => "Stopped",
            DisplayStatus::Unknown => "Status unavailable",
            DisplayStatus::Idle => bot.tagline.trim(),
        };
        let accent = c(bot.appearance.color.accent_rgba());
        let header = div().flex_none().flex().items_center().gap_3()
            .child(div().size(zpx(56.)).flex_none().rounded_full().overflow_hidden()
                .bg(accent.opacity(TEAM_AVATAR_TINT))
                .child(render_bot_avatar(&bot.id, bot.appearance, self.bot_avatar_path(&bot).as_deref(),
                    is_creator, BotMood::Idle, 56., self.clock_epoch, t, reduced)))
            .child(div().flex_1().min_w_0().flex().flex_col().gap_1()
                .child(div().truncate().text_size(zpx(18.)).font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text)).child(bot.name.clone()))
                .when(!status.is_empty(), |d| {
                    d.child(div().t_small().text_color(c(t.text_muted)).child(status.to_owned()))
                }))
            .child(super::controls::close_icon_button("bot-info-close-x", t)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss_bot_info(cx))));

        let tabs = self.render_segmented_control(
            "bot-info-tabs",
            &[("Overview", false), ("Instructions", true)],
            instructions,
            100.,
            t,
            cx,
            |this, next, _| {
                this.bots.info_instructions = next;
                this.bots.info_scroll.set_offset(gpui::point(px(0.), px(0.)));
            },
        );
        let body_scroll = div()
            .id("bot-info-scroll")
            .track_scroll(&self.bots.info_scroll)
            .w_full().min_h_0().flex_1().flex().flex_col().overflow_y_scroll().pr_1()
            .child(if instructions {
                self.teammate_instructions(&bot, false, t, cx)
            } else {
                self.teammate_overview(&bot, t, cx)
            });

        let card = div()
            .id(("bot-info-modal-card", info_gen as usize))
            .w(zpx(560.))
            .h(zpx(320.))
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
            .child(tabs)
            .child(crate::motion::fade_in(body_scroll, ("bot-info-tab", instructions as usize), reduced));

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
    let ring = if row_active {
        c(t.sidebar).blend(c(t.selected))
    } else {
        c(t.sidebar)
    };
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
    fn teammate_brief_keeps_one_line_and_omits_blank_descriptions() {
        let mut bot = Bot::dr_keelee();
        bot.tagline = "  Precise SVG\n illustration  ".into();
        assert_eq!(teammate_brief(&bot).as_deref(), Some("Precise SVG illustration"));
        bot.tagline = "  \n ".into();
        assert_eq!(teammate_brief(&bot), None);
    }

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

    fn example_team_store() -> BotsStore {
        let mut store = BotsStore::default();
        for name in ["Zuri", "Amir", "Nadia"] {
            let mut bot = Bot::dr_keelee();
            bot.id = name.to_lowercase();
            bot.name = name.into();
            bot.builtin = false;
            store.bots.push(bot);
        }
        store
    }

    #[test]
    fn team_roster_keeps_registry_order_and_leaves_creator_pinned_separately() {
        let store = example_team_store();
        let ids: Vec<_> = matching_team_rooms(&store, false, |_| unreachable!())
            .into_iter()
            .map(|bot| bot.id)
            .collect();
        assert_eq!(ids, ["zuri", "amir", "nadia"]);
    }

    #[test]
    fn team_search_includes_matching_creator_and_preserves_roster_order() {
        let store = example_team_store();
        let ids: Vec<_> =
            matching_team_rooms(&store, true, |bot| bot.is_creator() || bot.id != "amir")
                .into_iter()
                .map(|bot| bot.id)
                .collect();
        assert_eq!(ids, [DR_KEELEE_ID, "zuri", "nadia"]);
        assert!(matching_team_rooms(&store, true, |_| false).is_empty());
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

    #[test]
    fn short_bot_id_keeps_short_slugs_and_truncates_uuids() {
        assert_eq!(short_bot_id("dr-keelee"), "dr-keelee");
        assert_eq!(
            short_bot_id("bot-22c84d08-cafc-4fc3-806a-e606d1bd1747"),
            "bot-22c8…1747"
        );
    }

    #[test]
    fn dm_activity_parts_parses_failed_last_step_and_active_labels() {
        assert_eq!(
            dm_activity_parts("Failed · Confirming dimensions from the SVG"),
            (
                ActivityTone::Failed,
                Some("Failed"),
                "Confirming dimensions from the SVG"
            )
        );
        assert_eq!(
            dm_activity_parts("Last step · Reading the project files"),
            (ActivityTone::Active, None, "Reading the project files")
        );
        assert_eq!(
            dm_activity_parts("Mid step · Checking colors"),
            (ActivityTone::Active, None, "Checking colors")
        );
        assert_eq!(
            dm_activity_parts("Thinking through the request"),
            (ActivityTone::Active, None, "Thinking through the request")
        );
    }
}
