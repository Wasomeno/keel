//! Trace lines in the chat: tool calls, thinking, plans, subagents and past
//! turns, each one line with an icon, a title and an optional description.
//!
//! Motion is timestamp-driven: every progress value here is computed from
//! `rc.now` against a stored instant (a toggle, a tool's start or end), and
//! the view's motion ticker repaints while any of those windows is open. No
//! `with_animation`, so nothing nests and nothing repeats on its own.

use crate::hover_fade::{HoverFadeExt, reveal_on_hover};
use gpui::{
    AnyElement, ElementId, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};

use crate::code_block::{self, CodeAction, CodeBlockProps, CodeSize, CodeVariant, LineVariant};
use crate::icons::Icon;
use crate::markdown::ToolEntry;
use crate::motion::{ease_in_out, ease_out};
use crate::style::{KeelStyled, MONO, c, zpx};
use crate::trace::{PlanItem, StepBody, StepKind, StepStatus, TraceNode, TraceStep};
use crate::transcript::{RowAction, RowContext, TranscriptRowItem};

/// Line height (spec D4).
pub const LINE_H: f32 = 26.;
/// The hover pill reaches this far into the gutter; content stays on the
/// prose edge.
pub const INSET: f32 = 8.;
/// Expand / collapse / line entry, ms.
pub const OPEN_MS: f32 = crate::motion::FOLD_OPEN.as_millis() as f32;
/// Closing is quicker than opening.
pub const CLOSE_MS: f32 = crate::motion::FOLD_CLOSE.as_millis() as f32;
/// A live line arriving: fade and a 5 px rise on (0.2, 0.8, 0.2, 1), while
/// its height glides open so what's below slides rather than jumps.
pub const ENTER_MS: f32 = 220.;
const ENTER_RISE: f32 = 5.;
const ENTER_HEIGHT_MS: f32 = 200.;
/// Lines arriving together (within ~100 ms) step 30 ms apart, three at most.
const STAGGER_MS: f32 = 30.;
const STAGGER_CAP: usize = 3;
/// A finished line that streamed its output stays open this long, then folds.
pub const AUTO_CLOSE_DELAY_MS: f32 = 600.;
/// An error opens after this beat, so the status change reads first.
const ERROR_OPEN_DELAY_MS: f32 = 80.;
/// Running status crossfade.
const STATUS_FADE_MS: f32 = 160.;
/// Shimmer: a sweep of `SWEEP_MS`, then a rest, every `PERIOD_MS`.
const SHIMMER_SWEEP_MS: f32 = 1400.;
const SHIMMER_PERIOD_MS: f32 = 1800.;
/// At most this many titles shimmer in one group; the rest show the dot only.
const MAX_SHIMMERS: usize = 3;
/// Everything here that moves finishes within this long of its stamp; the
/// motion ticker keeps painting at 60 fps until then.
pub const TRANSITION_WINDOW_MS: i64 = (AUTO_CLOSE_DELAY_MS + CLOSE_MS + 120.) as i64;

/// `t` in 0..1 of a `ms`-long window that started `elapsed_ms` ago.
fn progress(elapsed_ms: f32, ms: f32) -> f32 {
    if ms <= 0. {
        1.
    } else {
        (elapsed_ms / ms).clamp(0., 1.)
    }
}

/// How open a fold is: 0 closed, 1 open, between while it moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fold {
    pub open: bool,
    /// Eased height factor this frame.
    pub height: f32,
    /// Eased opacity this frame.
    pub opacity: f32,
    /// Chevron turn, 0 right, 1 down.
    pub chevron: f32,
}

impl Fold {
    fn rest(open: bool) -> Self {
        let v = if open { 1. } else { 0. };
        Self {
            open,
            height: v,
            opacity: v,
            chevron: v,
        }
    }

    /// `open` reached `elapsed_ms` ago. Timing and movement are shared
    /// with native tree folds; trace keeps its early text fade.
    pub fn at(open: bool, elapsed_ms: Option<f32>, reduced: bool) -> Self {
        let Some(ms) = elapsed_ms.filter(|ms| *ms >= 0. && !reduced) else {
            return Self::rest(open);
        };
        Self {
            open,
            height: crate::motion::fold_fraction(open, ms, false),
            opacity: if open {
                ease_out(progress(ms, OPEN_MS * 0.6))
            } else {
                (1. - ease_out(progress(ms, CLOSE_MS * 0.8))).powf(1.2)
            },
            chevron: crate::motion::fold_fraction(open, ms, true),
        }
    }

    /// Body painted this frame (fully closed paints nothing).
    pub fn visible(&self) -> bool {
        self.height > 0.001 || self.open
    }

    pub fn settled(&self) -> bool {
        (self.height - if self.open { 1. } else { 0. }).abs() < 0.001
    }
}

/// When a line opens on its own: errors.
/// Running terminal commands stay minimized on default to eliminate layout shifts.
/// The user's choice (`over`) wins and animates from its toggle instant.
pub fn line_fold(
    step: &TraceStep,
    over: Option<bool>,
    toggled_ms: Option<f32>,
    now_ms: i64,
    reduced: bool,
) -> Fold {
    if let Some(open) = over {
        return Fold::at(open, toggled_ms, reduced);
    }
    let since_end = step.ended_ms.map(|end| (now_ms - end) as f32);
    match step.status {
        StepStatus::Error if has_body(step) => {
            Fold::at(true, since_end.map(|ms| ms - ERROR_OPEN_DELAY_MS), reduced)
        }
        _ => Fold::rest(false),
    }
}

fn has_body(step: &TraceStep) -> bool {
    if !step.children.is_empty() {
        return true;
    }
    match &step.body {
        StepBody::None | StepBody::Shots(_) | StepBody::Terminal { .. } => false,
        StepBody::Output { tail, .. } => !tail.trim().is_empty(),
        StepBody::Text(text) => !text.trim().is_empty(),
        StepBody::Plan(entries) => !entries.is_empty(),
        StepBody::Diff { .. } | StepBody::Links(_) => true,
        StepBody::Browser(b) => !b.rows.is_empty() || !b.raw.trim().is_empty(),
    }
}

/// Shimmer band position this frame: `Some(left)` as a fraction of the
/// title's width (the band is 0.6 wide), `None` during the rest.
pub fn shimmer_left(clock_ms: f32, phase: f32) -> Option<f32> {
    let t = ((clock_ms / SHIMMER_PERIOD_MS) + phase).fract() * SHIMMER_PERIOD_MS;
    (t < SHIMMER_SWEEP_MS).then(|| -0.6 + 1.6 * (t / SHIMMER_SWEEP_MS))
}

/// Text shimmer: the highlight eases through the title in `GLYPH_SWEEP_MS`,
/// then rests, every `GLYPH_PERIOD_MS`.
const GLYPH_SWEEP_MS: f32 = 1500.;
const GLYPH_PERIOD_MS: f32 = 1900.;
/// Peak: the muted title moves this far toward the full text color.
const GLYPH_PEAK: f32 = 0.85;

/// Where the highlight's center is this frame, as a fraction of the
/// title's length, or `None` during the rest. It starts and ends one
/// half-width outside the text, so it fades in and out at the edges.
pub fn glyph_center(clock_ms: f32, phase: f32, half: f32) -> Option<f32> {
    let t = ((clock_ms / GLYPH_PERIOD_MS) + phase).fract() * GLYPH_PERIOD_MS;
    (t < GLYPH_SWEEP_MS).then(|| -half + (1. + 2. * half) * ease_in_out(t / GLYPH_SWEEP_MS))
}

/// The highlight's half-width for a title of `chars` characters: about six
/// characters, never thinner than an eighth of the text or wider than half.
pub fn glyph_half_width(chars: usize) -> f32 {
    (6. / chars.max(1) as f32).clamp(0.12, 0.45)
}

/// How much of the highlight a glyph at `x` (0..1 along the title) gets: a
/// raised-cosine falloff, 1 at the center and 0 one half-width away.
pub fn glyph_weight(x: f32, center: f32, half: f32) -> f32 {
    let d = (x - center) / half;
    if d.abs() >= 1. {
        0.
    } else {
        0.5 + 0.5 * (std::f32::consts::PI * d).cos()
    }
}

fn lerp_color(a: gpui::Hsla, b: gpui::Hsla, t: f32) -> gpui::Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let m = |x: f32, y: f32| x + (y - x) * t;
    gpui::Rgba {
        r: m(a.r, b.r),
        g: m(a.g, b.g),
        b: m(a.b, b.b),
        a: m(a.a, b.a),
    }
    .into()
}

/// `text` as styled text whose glyphs brighten toward `peak` where the
/// highlight passes. `offset` and `total` place it within the whole title
/// (the verb and the subject share one sweep).
pub(crate) fn shimmer_text(
    text: String,
    offset: usize,
    total: usize,
    center: Option<f32>,
    half: f32,
    base: gpui::Hsla,
    peak: gpui::Hsla,
) -> gpui::StyledText {
    let Some(center) = center else {
        return gpui::StyledText::new(text);
    };
    let n = total.max(1) as f32;
    let mut runs: Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> = Vec::new();
    for (k, (at, ch)) in text.char_indices().enumerate() {
        let w = glyph_weight((offset + k) as f32 / n + 0.5 / n, center, half);
        if w < 0.02 || ch.is_whitespace() {
            continue;
        }
        let color = lerp_color(base, peak, w * GLYPH_PEAK);
        runs.push((
            at..at + ch.len_utf8(),
            gpui::HighlightStyle {
                color: Some(color),
                ..Default::default()
            },
        ));
    }
    gpui::StyledText::new(text).with_highlights(runs)
}

/// Opacity of the running dot: breathes 0.35..1 on the shared clock.
pub fn dot_opacity(clock_ms: f32, phase: f32) -> f32 {
    let x = ((clock_ms / 1600.) + phase).fract() * std::f32::consts::TAU;
    0.35 + 0.65 * (0.5 - 0.5 * x.cos())
}

/// Opacity and rise of a line that arrived `age_ms` ago, `k`-th of a burst.
pub fn entry(age_ms: f32, k: usize, reduced: bool) -> (f32, f32) {
    if reduced {
        return (1., 0.);
    }
    let t = progress(age_ms - STAGGER_MS * k.min(STAGGER_CAP) as f32, ENTER_MS);
    if t >= 1. {
        // Land exactly: no sub-pixel offset left behind.
        return (1., 0.);
    }
    let p = crate::motion::ease_pill_in(t);
    (p, ENTER_RISE * (1. - p))
}

/// How open (0..1) an arriving line's height is: it glides over 200 ms on
/// the same stagger, so the rows below slide down instead of jumping.
pub fn entry_height(age_ms: f32, k: usize, reduced: bool) -> f32 {
    if reduced {
        return 1.;
    }
    ease_out(progress(
        age_ms - STAGGER_MS * k.min(STAGGER_CAP) as f32,
        ENTER_HEIGHT_MS,
    ))
}

fn icon_for(step: &TraceStep, name: &str) -> Icon {
    if step.status == StepStatus::Pending && step.kind == StepKind::Plan {
        return Icon::Circle;
    }
    if let Some(op) = step.browser {
        return crate::browser_trace::icon(op);
    }
    match step.kind {
        StepKind::Read => Icon::FileText,
        StepKind::Edit => Icon::FilePen,
        StepKind::Delete => Icon::Trash,
        StepKind::Move => Icon::MoveRight,
        StepKind::Search => Icon::Search,
        StepKind::Execute => Icon::Terminal,
        StepKind::Think => Icon::Brain,
        StepKind::Fetch | StepKind::Sources => Icon::Globe,
        StepKind::SwitchMode => Icon::Reload,
        StepKind::Browser => crate::transcript::browser_step(name).map_or(Icon::Globe, |s| s.icon),
        StepKind::Subagent => Icon::Agent,
        StepKind::Plan => Icon::ListChecks,
        StepKind::Memory => {
            if crate::trace::memory_writes(name) {
                Icon::PenLine
            } else {
                Icon::BookOpen
            }
        }
        StepKind::Other => Icon::Tool,
    }
}

/// The title split into the verb ("Ran", "Failed to run") and the subject,
/// which paints in mono when it is a path or a command.
fn split_title(step: &TraceStep) -> (String, String) {
    let title = step.title();
    let subject = step.subject.trim();
    if !subject.is_empty() && title.ends_with(subject) && title.len() > subject.len() {
        let head = title[..title.len() - subject.len()].trim_end().to_string();
        return (head, subject.to_string());
    }
    (title, String::new())
}

fn mono_subject(kind: StepKind) -> bool {
    matches!(
        kind,
        StepKind::Read
            | StepKind::Edit
            | StepKind::Delete
            | StepKind::Move
            | StepKind::Execute
            | StepKind::Search
    )
}

/// Paths keep their file name: the middle goes.
fn middle_ellipsis(path: &str, max: usize) -> String {
    let n = path.chars().count();
    if n <= max || !path.contains('/') {
        return path.to_string();
    }
    let keep_tail = path
        .rsplit('/')
        .next()
        .map_or(0, |f| f.chars().count() + 1)
        .min(max.saturating_sub(4));
    let head: String = path
        .chars()
        .take(max.saturating_sub(keep_tail + 1))
        .collect();
    let tail: String = path.chars().skip(n - keep_tail).collect();
    format!("{head}…{tail}")
}

/// Per-line inputs that do not live on the step.
pub struct LineCtx<'a> {
    pub line_id: String,
    pub name: &'a str,
    pub over: Option<bool>,
    /// The line shimmers (running, under the cap, motion on).
    pub shimmer: bool,
    /// Burst index for the entry stagger.
    pub burst: usize,
    /// The command the output belongs to (execute lines prefix `$ cmd`).
    pub command: Option<String>,
    /// A title not derived from the step ("Explored 4 files").
    pub title: Option<String>,
    /// The row's own `expanded` is the open state: a click sends the plain
    /// row id (thinking, plans) instead of a `{line}=0/1` choice.
    pub row_toggle: bool,
    /// Optional custom leading visual (e.g. animated subagent creature) replacing the default icon.
    pub leading_icon: Option<AnyElement>,
    /// Width and height of the custom leading box (22 for the creatures and
    /// avatars; a plain status icon's 16 keeps titles in one column).
    pub leading_px: f32,
}

impl<'a> LineCtx<'a> {
    pub fn new(line_id: String, name: &'a str) -> Self {
        Self {
            line_id,
            name,
            over: None,
            shimmer: false,
            burst: 0,
            command: None,
            title: None,
            row_toggle: false,
            leading_icon: None,
            leading_px: 22.,
        }
    }
}

/// One trace line, and its body when open.
pub fn render_line(step: &TraceStep, mut lc: LineCtx, depth: usize, rc: &RowContext) -> AnyElement {
    let t = rc.tokens;
    let now_ms = rc.now_ms;
    let toggled_ms = rc
        .toggles
        .get(&lc.line_id)
        .map(|(_, at)| rc.now.saturating_duration_since(*at).as_secs_f32() * 1000.);
    let expandable = has_body(step);
    let fold = if expandable {
        line_fold(step, lc.over, toggled_ms, now_ms, rc.reduced)
    } else {
        Fold::rest(false)
    };
    let clock = rc
        .now
        .saturating_duration_since(rc.clock_epoch)
        .as_secs_f32()
        * 1000.;
    let phase = (lc.burst as f32 * 0.17).fract();

    let (head, subject) = match &lc.title {
        Some(title) => (title.clone(), String::new()),
        None => split_title(step),
    };
    let (head_color, subject_color, icon_color) = match step.status {
        StepStatus::Error => (t.danger, t.text, t.danger),
        StepStatus::Running => (t.text_muted, t.text_muted, t.text_muted),
        StepStatus::Pending => (t.text_faint, t.text_faint, t.text_faint),
        StepStatus::Cancelled => (
            t.text_faint,
            t.text_faint,
            crate::style::with_alpha(t.text_faint, 0x99),
        ),
        StepStatus::Done => (t.text_muted, t.text_muted, t.text_faint),
    };
    // A just-finished line crossfades its icon tint from the running one.
    let since_end = step
        .ended_ms
        .map(|e| (now_ms - e) as f32)
        .unwrap_or(f32::MAX);
    let settle = if rc.reduced {
        1.
    } else {
        ease_out(progress(since_end, STATUS_FADE_MS))
    };
    let description = step.description.clone();

    // Running to done: the old title (still shimmering) and icon fade out
    // over the new ones in STATUS_FADE_MS, instead of a swap.
    let was = (!rc.reduced
        && lc.title.is_none()
        && step.status != StepStatus::Running
        && since_end < STATUS_FADE_MS)
        .then(|| {
            let mut was = step.clone();
            was.status = StepStatus::Running;
            was
        });
    let was_title = was
        .as_ref()
        .map(split_title)
        .filter(|old| *old != (head.clone(), subject.clone()));
    let was_icon = was
        .as_ref()
        .map(|w| icon_for(w, lc.name))
        .filter(|old| *old != icon_for(step, lc.name));

    // Running: the icon itself breathes (no badge dot over it).
    let breathe = if step.status == StepStatus::Running && !rc.reduced {
        0.5 + 0.5 * (dot_opacity(clock, phase) - 0.35) / 0.65
    } else {
        1.
    };
    let icon = if let Some(custom) = lc.leading_icon.take() {
        div()
            .relative()
            .flex_none()
            .size(zpx(lc.leading_px))
            .flex()
            .items_center()
            .justify_center()
            .child(custom)
    } else {
        div()
            .relative()
            .flex_none()
            .size(zpx(16.))
            .flex()
            .items_center()
            .justify_center()
            .text_color(c(icon_color))
            .opacity((0.6 + 0.4 * settle) * breathe)
            .child(
                div()
                    .when(was_icon.is_some(), |d| d.opacity(settle))
                    .child(icon_for(step, lc.name).el(zpx(14.))),
            )
            .children(was_icon.map(|old| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(1. - settle)
                    .child(old.el(zpx(14.)))
            }))
    };

    let mono = mono_subject(step.kind);
    let shown_subject = |subject: &str| {
        if mono
            && matches!(
                step.kind,
                StepKind::Read | StepKind::Edit | StepKind::Delete | StepKind::Move
            )
        {
            middle_ellipsis(subject, 64)
        } else {
            subject.to_string()
        }
    };
    // The shimmer lights the glyphs only: per-character colors from a soft
    // moving highlight, no band painted over the line.
    let peak = c(t.text);
    let title_row =
        |head: String, subject_text: String, shimmer: bool, head_color: u32, subject_color: u32| {
            let total = head.chars().count()
                + usize::from(!subject_text.is_empty())
                + subject_text.chars().count();
            let half = glyph_half_width(total);
            let center = (shimmer && !rc.reduced)
                .then(|| glyph_center(clock, phase, half))
                .flatten();
            let head_len = head.chars().count();
            let head_el = shimmer_text(head, 0, total, center, half, c(head_color), peak);
            let subject_el = (!subject_text.is_empty()).then(|| {
                shimmer_text(
                    subject_text,
                    head_len + 1,
                    total,
                    center,
                    half,
                    c(subject_color),
                    peak,
                )
            });
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(zpx(4.))
                .child(
                    div()
                        .flex_none()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(head_color))
                        .child(head_el),
                )
                .when_some(subject_el, |d, subject_el| {
                    d.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(c(subject_color))
                            .when(mono, |d| d.font_family(MONO).text_size(zpx(11.5)))
                            .child(subject_el),
                    )
                })
        };
    let subject_text = shown_subject(&subject);
    let fading = was_title.is_some();
    let label_swap = rc.tool_from.get(&step.id);
    let title = if label_swap.is_some() && lc.title.is_none() {
        fading_content(&head, label_swap, rc, |text| {
            title_row(
                text.to_string(),
                String::new(),
                lc.shimmer,
                head_color,
                subject_color,
            )
        })
    } else {
        div()
            .relative()
            .min_w_0()
            .flex_shrink_1()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .t_small()
            .child(
                title_row(head, subject_text, lc.shimmer, head_color, subject_color)
                    .when(fading, |d| d.opacity(settle)),
            )
            .children(was_title.map(|(old_head, old_subject)| {
                // The running look it had: muted, and its shimmer fading with it.
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .opacity(1. - settle)
                    .child(title_row(
                        old_head,
                        shown_subject(&old_subject),
                        true,
                        t.text_muted,
                        t.text_muted,
                    ))
            }))
            .into_any_element()
    };

    let desc = description.map(|text| {
        let diffstat = matches!(step.body, StepBody::Diff { .. }) && text.starts_with('+');
        let el = div()
            .flex_none()
            .t_caption()
            .text_color(c(t.text_faint))
            .whitespace_nowrap();
        if diffstat {
            let (add, del) = text.split_once(' ').unwrap_or((&text, ""));
            el.font_family(MONO)
                .flex()
                .gap(zpx(4.))
                .child(
                    div()
                        .text_color(c(t.success).opacity(0.85))
                        .child(add.to_string()),
                )
                .child(
                    div()
                        .text_color(c(t.danger).opacity(0.85))
                        .child(del.to_string()),
                )
        } else {
            el.child(text)
        }
    });

    let chevron = expandable.then(|| {
        let turned =
            Icon::ChevronDown
                .el(zpx(12.))
                .with_transformation(gpui::Transformation::rotate(gpui::radians(
                    -std::f32::consts::FRAC_PI_2 * (1. - fold.chevron),
                )));
        div().flex_none().text_color(c(t.text_faint)).child(turned)
    });

    let line_id = lc.line_id.clone();
    let on_action = rc.on_action.clone();
    let open_now = fold.open;
    let row_toggle = lc.row_toggle;
    let line = div()
        .id(ElementId::Name(format!("trace-{}", lc.line_id).into()))
        .h(zpx(LINE_H))
        .px(zpx(INSET))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(8.))
        .rounded(crate::style::r_md())
        .when(expandable, |d| {
            d.hover_fade(c(t.hover), Some(c(t.selected)))
        })
        .child(icon)
        .child(title)
        .children(desc)
        .children(chevron)
        .when(expandable, |d| {
            d.cursor_pointer().on_click(move |_, _, cx| {
                let row_id = if row_toggle {
                    line_id.clone()
                } else {
                    format!("{line_id}={}", if open_now { 0 } else { 1 })
                };
                on_action(RowAction::Toggle { row_id }, cx);
            })
        });

    let body = (expandable && fold.visible()).then(|| {
        let content = render_body(step, &lc, depth, rc);
        let el = div()
            .ml(zpx(15.))
            .pl(zpx(12.))
            .py(zpx(4.))
            .border_l_1()
            .border_color(c(t.border))
            .flex()
            .flex_col()
            .gap(zpx(4.))
            .child(content);
        fold_clip(el, &lc.line_id, body_height(step), fold, rc)
    });

    let age = step
        .started_ms
        .map(|s| (now_ms - s) as f32)
        .unwrap_or(f32::MAX);
    let window = ENTER_MS + STAGGER_MS * STAGGER_CAP as f32 + 20.;
    let (opacity, rise) = if age < window {
        entry(age, lc.burst, rc.reduced)
    } else {
        (1., 0.)
    };
    let opening = if age < window && !fold.visible() {
        entry_height(age, lc.burst, rc.reduced)
    } else {
        1.
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .when(opacity < 1., |d| {
            d.opacity(opacity).relative().top(zpx(rise))
        })
        .when(opening < 1., |d| {
            d.max_h(zpx(LINE_H * opening)).overflow_hidden()
        })
        .child(line)
        .children(body)
        .into_any_element()
}

/// A fold's body: at rest as is; moving, clipped to `fold.height` of its
/// natural height, measured as it draws (so the glide tracks the real body
/// instead of an estimate that hangs or snaps). `est` covers the one frame
/// before the first measure.
fn fold_clip(el: gpui::Div, line_id: &str, est: f32, fold: Fold, rc: &RowContext) -> AnyElement {
    let key = format!("fold:{line_id}");
    let heights = rc.row_heights.clone();
    let already_measured = heights.borrow().contains_key(&key);
    let natural = heights
        .borrow()
        .get(&key)
        .copied()
        .map_or(zpx(est), gpui::px);
    if fold.settled() && fold.open {
        if already_measured {
            return div().relative().child(el).into_any_element();
        }
        let measure = gpui::canvas(
            move |bounds, _, _| {
                heights
                    .borrow_mut()
                    .insert(key, f32::from(bounds.size.height));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        return div().relative().child(el).child(measure).into_any_element();
    }
    let measure = gpui::canvas(
        move |bounds, _, _| {
            heights
                .borrow_mut()
                .insert(key, f32::from(bounds.size.height));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let nudge = if fold.open {
        4. * (1. - fold.height)
    } else {
        0.
    };
    div()
        .overflow_hidden()
        .h(natural * fold.height)
        .opacity(fold.opacity)
        .child(
            div()
                .relative()
                .flex_none()
                .top(zpx(nudge))
                .child(el)
                .child(measure),
        )
        .into_any_element()
}

/// The fold's height before its body has been measured.
fn body_height(step: &TraceStep) -> f32 {
    let pad = 8. + 2.;
    let children_h = if step.children.is_empty() {
        0.
    } else {
        step.children.len() as f32 * LINE_H
    };
    let main_h = match &step.body {
        StepBody::Output { tail, .. } if !tail.trim().is_empty() => {
            (tail.lines().count().max(1) as f32 * 16. + 16. + 2. + 16.)
                .min(code_block::COMPACT_CAP + 2.)
        }
        StepBody::Diff { new, old, .. } => {
            let n = new.lines().count() + old.as_deref().map_or(0, |o| o.lines().count());
            (n.max(1) as f32 * 16. + 18.).min(code_block::COMPACT_CAP + 2.)
        }
        StepBody::Text(text) => {
            text.lines()
                .map(|l| l.chars().count() / 90 + 1)
                .sum::<usize>() as f32
                * 16.
        }
        StepBody::Plan(entries) => entries.len() as f32 * LINE_H,
        StepBody::Links(links) => links.len().max(1) as f32 * LINE_H,
        StepBody::Browser(b) => b.rows.len() as f32 * BROWSER_ROW_H + BROWSER_ROW_H + 4.,
        _ => {
            if children_h > 0. {
                0.
            } else {
                LINE_H
            }
        }
    };
    let gap = if children_h > 0. && main_h > 0. {
        4.
    } else {
        0.
    };
    children_h + gap + main_h + pad
}

fn copy_action(rc: &RowContext, row_id: String) -> code_block::OnCodeAction {
    let on_action = rc.on_action.clone();
    std::rc::Rc::new(move |action, cx| match action {
        CodeAction::Copy { text } => {
            on_action(
                RowAction::Copy {
                    row_id: row_id.clone(),
                    content: text,
                },
                cx,
            );
        }
        CodeAction::ShowFull {
            content,
            title,
            error,
        }
        | CodeAction::OpenViewer {
            content,
            title,
            error,
        } => {
            on_action(
                RowAction::OpenFullOutput {
                    title,
                    content,
                    error,
                },
                cx,
            );
        }
        _ => {}
    })
}

fn compact(
    rc: &RowContext,
    id: &str,
    content: String,
    variants: Option<Vec<LineVariant>>,
    error: bool,
    title: Option<String>,
) -> AnyElement {
    let mut props = CodeBlockProps::new(id.to_string(), content, CodeSize::Compact);
    props.title = title;
    props.line_variants = variants;
    props.variant = if error {
        CodeVariant::Destructive
    } else {
        CodeVariant::Default
    };
    props.copied = rc.copied.as_deref() == Some(id);
    props.copied_at = rc.copied_at.filter(|_| props.copied);
    props.reduced = rc.reduced;
    code_block::render(
        &props,
        rc.tokens,
        &rc.syntax,
        rc.viewport_h,
        copy_action(rc, id.to_string()),
    )
}

fn render_body(step: &TraceStep, lc: &LineCtx, depth: usize, rc: &RowContext) -> AnyElement {
    let main = render_step_body_only(step, lc, rc);
    if step.children.is_empty() {
        return main.unwrap_or_else(|| div().into_any_element());
    }
    let children_el = div()
        .flex()
        .flex_col()
        .children(step.children.iter().enumerate().map(|(k, child)| {
            let line_id = format!("{}/{}", lc.line_id, child.id);
            let over = rc.open_lines.get(&line_id).copied();
            let mut child_lc = LineCtx::new(line_id, "");
            // Opening a single-call script should reveal its result in one click.
            child_lc.over = over.or_else(|| {
                (lc.name == "script"
                    && step.children.len() == 1
                    && child.status == StepStatus::Done
                    && matches!(child.body, StepBody::Output { .. }))
                .then_some(true)
            });
            child_lc.shimmer = child.status == StepStatus::Running && k < MAX_SHIMMERS;
            child_lc.burst = k;
            if child.kind == StepKind::Execute && !child.subject.is_empty() {
                child_lc.command = Some(child.subject.clone());
            }
            render_line(child, child_lc, depth + 1, rc)
        }));
    match main {
        Some(body_el) => div()
            .flex()
            .flex_col()
            .gap(zpx(4.))
            .child(children_el)
            .child(body_el)
            .into_any_element(),
        None => children_el.into_any_element(),
    }
}

fn render_step_body_only(step: &TraceStep, lc: &LineCtx, rc: &RowContext) -> Option<AnyElement> {
    let t = rc.tokens;
    let id = format!("{}-body", lc.line_id);
    match &step.body {
        StepBody::Output { tail, error } if !tail.trim().is_empty() => {
            let tail = tail.trim_end_matches('\n');
            let (title, content) = match &lc.command {
                Some(cmd) if !cmd.is_empty() => {
                    (Some(format!("$ {cmd}")), format!("$ {cmd}\n{tail}"))
                }
                _ => (
                    Some(lc.name.to_string()).filter(|s| !s.is_empty()),
                    tail.to_string(),
                ),
            };
            Some(compact(rc, &id, content, None, *error, title))
        }
        StepBody::Diff { old, new, .. } => {
            let lines = match old {
                Some(old) => code_block::diff_lines(old, new),
                None if new.lines().any(|l| l.starts_with("@@")) => code_block::parse_unified(new)
                    .into_iter()
                    .map(|l| (l.variant, l.text))
                    .collect(),
                None => new
                    .lines()
                    .map(|l| (LineVariant::Added, l.to_string()))
                    .collect(),
            };
            let (content, variants) = code_block::join_diff(&lines);
            Some(compact(rc, &id, content, Some(variants), false, None))
        }
        StepBody::Text(text) if !text.trim().is_empty() => {
            Some(render_thought_markdown(text, t, !rc.plain_thinking))
        }
        StepBody::Plan(entries) => Some(plan_entries(entries, &lc.line_id, rc)),
        StepBody::Browser(b) => Some(browser_body(b, &lc.line_id, rc)),
        // Sources a web search or read used: the site, then the address.
        StepBody::Links(links) => Some(
            div()
                .flex()
                .flex_col()
                .children(links.iter().map(|link| {
                    div()
                        .h(zpx(LINE_H))
                        .flex()
                        .items_center()
                        .gap(zpx(8.))
                        .t_small()
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_none()
                                .text_color(c(t.text_muted))
                                .child(link.title.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(c(t.text_muted).opacity(0.6))
                                .child(link.url.clone()),
                        )
                }))
                .into_any_element(),
        ),
        _ => None,
    }
}

/// True for OpenAI GPT-6 family models (e.g. `gpt-6-luna`, `openai/gpt-6.2-astra`).
pub(crate) fn is_openai_6_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    let id = lower.rsplit('/').next().unwrap_or(&lower);
    id == "gpt-6" || id.starts_with("gpt-6-") || id.starts_with("gpt-6.")
}

fn thought_highlight_style(
    span: &crate::markdown::InlineSpan,
    t: keel_theme::Tokens,
    allow_bold: bool,
) -> Option<gpui::HighlightStyle> {
    let mut style = gpui::HighlightStyle::default();
    let mut styled = false;
    if allow_bold && span.style.bold {
        style.font_weight = Some(gpui::FontWeight::SEMIBOLD);
        style.color = Some(c(t.text));
        styled = true;
    }
    if span.style.italic {
        style.font_style = Some(gpui::FontStyle::Italic);
        styled = true;
    }
    if span.style.strike {
        style.strikethrough = Some(gpui::StrikethroughStyle {
            thickness: zpx(1.),
            color: Some(c(t.text_faint)),
        });
        styled = true;
    }
    if span.style.code {
        style.color = Some(c(t.text));
        style.background_color = Some(c(t.input));
        styled = true;
    }
    if span.link.is_some() {
        style.color = Some(c(t.accent));
        styled = true;
    }
    styled.then_some(style)
}

fn thought_styled_text(
    text: &str,
    spans: &[crate::markdown::InlineSpan],
    t: keel_theme::Tokens,
    allow_bold: bool,
) -> gpui::StyledText {
    let mut highlights: Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> = Vec::new();
    for span in spans {
        if span.range.start >= span.range.end || span.range.end > text.len() {
            continue;
        }
        if let Some(style) = thought_highlight_style(span, t, allow_bold) {
            highlights.push((span.range.clone(), style));
        }
    }
    gpui::StyledText::new(text.to_string()).with_highlights(highlights)
}

fn render_thought_markdown(text: &str, t: keel_theme::Tokens, allow_bold: bool) -> AnyElement {
    use crate::markdown::TranscriptBlock;
    let blocks = crate::markdown::parse_markdown_blocks("think", text);
    if blocks.is_empty() {
        return div()
            .t_small()
            .text_color(c(t.text_muted))
            .whitespace_normal()
            .child(text.to_string())
            .into_any_element();
    }
    let children = blocks.into_iter().map(|block| match block {
        TranscriptBlock::Paragraph { content, spans, .. }
        | TranscriptBlock::Quote { content, spans, .. } => div()
            .t_small()
            .text_color(c(t.text_muted))
            .whitespace_normal()
            .child(thought_styled_text(&content, &spans, t, allow_bold))
            .into_any_element(),
        TranscriptBlock::Heading { content, spans, .. } => {
            let el = div()
                .t_small()
                .whitespace_normal()
                .child(thought_styled_text(&content, &spans, t, allow_bold));
            if allow_bold {
                el.font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
            } else {
                el.text_color(c(t.text_muted))
            }
            .into_any_element()
        }
        TranscriptBlock::List { items, .. } => div()
            .flex()
            .flex_col()
            .gap(zpx(2.))
            .children(items.into_iter().map(|item| {
                div()
                    .pl(zpx(item.depth as f32 * 12.))
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(zpx(6.))
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(div().flex_none().child(item.marker))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .whitespace_normal()
                            .child(thought_styled_text(&item.text, &item.spans, t, allow_bold)),
                    )
            }))
            .into_any_element(),
        TranscriptBlock::Code { content, .. } => div()
            .px(zpx(6.))
            .py(zpx(4.))
            .rounded(crate::style::r_md())
            .bg(c(t.input))
            .font_family(MONO)
            .text_size(zpx(11.5))
            .text_color(c(t.text_muted))
            .whitespace_normal()
            .child(content)
            .into_any_element(),
        TranscriptBlock::Rule { .. } => {
            div().h(zpx(1.)).w_full().bg(c(t.border)).into_any_element()
        }
        _ => div().into_any_element(),
    });
    div()
        .flex()
        .flex_col()
        .gap(zpx(6.))
        .children(children)
        .into_any_element()
}

/// One label/value row of a browser body.
const BROWSER_ROW_H: f32 = 18.;

/// A browser action's body: URL, title and result as short rows, and a
/// "Raw" toggle that shows the tool's own output in a compact code block.
fn browser_body(
    b: &crate::browser_trace::BrowserBody,
    line_id: &str,
    rc: &RowContext,
) -> AnyElement {
    let t = rc.tokens;
    let raw_id = format!("{line_id}~raw");
    let raw_open = rc.open_lines.get(&raw_id).copied().unwrap_or(false);
    let toggled_ms = rc
        .toggles
        .get(&raw_id)
        .map(|(_, at)| rc.now.saturating_duration_since(*at).as_secs_f32() * 1000.);
    let fold = Fold::at(raw_open, toggled_ms, rc.reduced);
    let rows = b.rows.iter().map(|(label, value)| {
        let error = *label == "Error";
        div()
            .min_h(zpx(BROWSER_ROW_H))
            .flex()
            .flex_row()
            .items_baseline()
            .gap(zpx(8.))
            .child(
                div()
                    .flex_none()
                    .w(zpx(40.))
                    .t_caption()
                    .text_color(c(t.text_faint))
                    .child(*label),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .t_small()
                    .text_color(c(if error { t.danger } else { t.text_muted }))
                    .when(matches!(*label, "URL" | "Saved"), |d| {
                        d.font_family(MONO).text_size(zpx(11.5))
                    })
                    .child(value.clone()),
            )
    });
    let on_action = rc.on_action.clone();
    let toggle_id = raw_id.clone();
    let toggle = (!b.raw.trim().is_empty()).then(|| {
        div()
            .id(ElementId::Name(format!("trace-{raw_id}").into()))
            .mt(zpx(2.))
            .px(zpx(4.))
            .h(zpx(BROWSER_ROW_H))
            .flex()
            .items_center()
            .gap(zpx(4.))
            .rounded(crate::style::r_md())
            .cursor_pointer()
            .t_caption()
            .text_color(c(t.text_faint))
            .hover(|s| s.text_color(c(t.text_muted)))
            .hover_fade(c(t.hover), None)
            .child(Icon::ChevronDown.el(zpx(10.)).with_transformation(
                gpui::Transformation::rotate(gpui::radians(
                    -std::f32::consts::FRAC_PI_2 * (1. - fold.chevron),
                )),
            ))
            .child("Raw")
            .on_click(move |_, _, cx| {
                on_action(
                    RowAction::Toggle {
                        row_id: format!("{toggle_id}={}", if raw_open { 0 } else { 1 }),
                    },
                    cx,
                );
            })
    });
    let raw = (fold.visible() && !b.raw.trim().is_empty()).then(|| {
        let est = (b.raw.lines().count().max(1) as f32 * 16. + 18.)
            .min(code_block::COMPACT_CAP + 2.)
            + 2.;
        let el = div().w_full().pt(zpx(2.)).child(compact(
            rc,
            &format!("{line_id}-raw"),
            b.raw.clone(),
            None,
            b.error,
            None,
        ));
        div().w_full().child(fold_clip(el, &raw_id, est, fold, rc))
    });
    div()
        .flex()
        .flex_col()
        .items_start()
        .children(rows.map(|r| r.w_full()))
        .children(toggle)
        .children(raw)
        .into_any_element()
}

fn plan_step(entry: &PlanItem, ix: usize) -> TraceStep {
    let status = match entry.status.as_str() {
        "completed" | "done" | "complete" => StepStatus::Done,
        "in_progress" | "inProgress" | "running" => StepStatus::Running,
        "failed" | "error" => StepStatus::Error,
        "cancelled" | "canceled" => StepStatus::Cancelled,
        _ => StepStatus::Pending,
    };
    let mut step = TraceStep::plan(format!("entry{ix}"), Vec::new(), status);
    step.kind = StepKind::Other;
    step.subject = entry.content.clone();
    step.body = StepBody::None;
    step
}

fn plan_entries(entries: &[PlanItem], line_id: &str, rc: &RowContext) -> AnyElement {
    let t = rc.tokens;
    div()
        .flex()
        .flex_col()
        .children(entries.iter().enumerate().map(|(ix, entry)| {
            let step = plan_step(entry, ix);
            let (icon, color) = match step.status {
                StepStatus::Done => (Icon::Check, t.success),
                StepStatus::Running => (Icon::Circle, t.text),
                StepStatus::Error => (Icon::Alert, t.danger),
                _ => (Icon::Circle, t.text_faint),
            };
            let text_color = match step.status {
                StepStatus::Done => t.text_faint,
                StepStatus::Running => t.text,
                _ => t.text_muted,
            };
            let clock = rc
                .now
                .saturating_duration_since(rc.clock_epoch)
                .as_secs_f32()
                * 1000.;
            div()
                .id(ElementId::Name(format!("{line_id}-plan{ix}").into()))
                .h(zpx(LINE_H))
                .px(zpx(INSET))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .child(
                    div()
                        .flex_none()
                        .size(zpx(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(c(color))
                        .when(step.status == StepStatus::Running && !rc.reduced, |d| {
                            d.opacity(dot_opacity(clock, 0.))
                        })
                        .child(icon.el(zpx(12.))),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .t_small()
                        .text_color(c(text_color))
                        .when(step.status == StepStatus::Done, |d| d.line_through())
                        .child(entry.content.clone()),
                )
        }))
        .into_any_element()
}

/// Browser calls in a row with the same step read as one line, "×2".
fn fold_repeats(steps: Vec<(TraceStep, String)>) -> Vec<(TraceStep, String, usize)> {
    let mut out: Vec<(TraceStep, String, usize)> = Vec::new();
    for (step, name) in steps {
        if let Some((last, last_name, n)) = out.last_mut()
            && step.kind == StepKind::Browser
            && last.kind == StepKind::Browser
            && last.verb == step.verb
            && last.subject == step.subject
            && !matches!(step.status, StepStatus::Error)
            && !matches!(last.status, StepStatus::Error)
        {
            *n += 1;
            *last_name = name;
            last.status = step.status;
            last.ended_ms = step.ended_ms;
            continue;
        }
        out.push((step, name, 1));
    }
    out
}

/// A call's line, tagged "Allowed" when the user cleared it at an approval
/// card (the card's receipt folds into the call, see `turn::fold_allowed`).
fn step_of(tool: &ToolEntry) -> TraceStep {
    let mut step = TraceStep::from(tool);
    let tag = match tool.allowed {
        Some(keel_proto::Decision::AlwaysAllowed) => "Always allowed",
        Some(_) => "Allowed",
        None => return step,
    };
    step.description = Some(match step.description.take() {
        Some(rest) if !rest.is_empty() => format!("{tag} · {rest}"),
        _ => tag.to_string(),
    });
    step
}

fn build_tool_steps(tools: &[ToolEntry]) -> Vec<(TraceStep, String)> {
    let script_parents: std::collections::HashSet<&str> = tools
        .iter()
        .filter(|t| !t.is_receipt() && t.name == "script")
        .map(|t| t.tool_id.as_str())
        .collect();
    let mut script_children: std::collections::HashMap<&str, Vec<TraceStep>> =
        std::collections::HashMap::new();
    let mut top_tools: Vec<&ToolEntry> = Vec::with_capacity(tools.len());
    for tool in tools.iter().filter(|t| !t.is_receipt()) {
        if let Some((parent_id, _)) = tool.tool_id.rsplit_once("/script/")
            && script_parents.contains(parent_id)
        {
            script_children
                .entry(parent_id)
                .or_default()
                .push(step_of(tool));
            continue;
        }
        top_tools.push(tool);
    }
    top_tools
        .into_iter()
        .map(|tool| {
            let mut step = step_of(tool);
            if tool.name == "script"
                && let Some(children) = script_children.remove(tool.tool_id.as_str())
            {
                let failed = children
                    .iter()
                    .filter(|c| c.status == StepStatus::Error)
                    .count();
                let count = children.len();
                let mut parts = vec![if count == 1 {
                    "1 call".to_string()
                } else {
                    format!("{count} calls")
                }];
                if failed > 0 {
                    parts.push(format!("{failed} failed"));
                }
                if let Some(dur) = step.description.take() {
                    parts.push(dur);
                }
                step.description = Some(parts.join(" · "));
                // A script often returns just the exit line or echoes the
                // entire command result. Keep any distinct script summary.
                if let [child] = children.as_slice()
                    && let (StepBody::Output { tail, .. }, StepBody::Output { tail: output, .. }) =
                        (&step.body, &child.body)
                    && (tail == output
                        || (tail.starts_with("Command ")
                            && output.lines().next() == Some(tail.as_str())))
                {
                    step.body = StepBody::None;
                }
                step.children = children;
            }
            (step, tool.name.clone())
        })
        .collect()
}

fn tool_nodes(tools: &[ToolEntry]) -> Vec<TraceNode> {
    // A single call cannot have nested script children or repeated siblings.
    if let [tool] = tools {
        return if tool.is_receipt() {
            Vec::new()
        } else {
            vec![TraceNode::Step(step_of(tool))]
        };
    }
    let steps = fold_repeats(build_tool_steps(tools))
        .into_iter()
        .map(|(mut step, _, n)| {
            if n > 1 {
                step.description = Some(format!("×{n}"));
            }
            step
        })
        .collect();
    crate::trace::group_steps(steps)
}

/// A run of tool calls with nested script output and repeated browser actions.
pub fn render_tool_group(
    item: &TranscriptRowItem,
    tools: &[ToolEntry],
    overrides: &[(String, bool)],
    rc: &RowContext,
) -> gpui::Div {
    let group_id = item.row_id().to_string();
    let over = |line: &str| {
        overrides
            .iter()
            .find(|(id, _)| id == line)
            .map(|(_, open)| *open)
    };
    // Most groups are one call or a script and its children. Skip the
    // per-row index for small groups, keeping the same last-id-wins lookup.
    let names = (tools.len() > 8).then(|| {
        tools
            .iter()
            .map(|t| (t.tool_id.as_str(), t))
            .collect::<std::collections::HashMap<_, _>>()
    });
    let nodes = tool_nodes(tools);
    let mut shimmers = 0usize;
    // Lines that started together cascade in.
    let mut last_start: Option<i64> = None;
    let mut burst = 0usize;
    let mut next_burst = |start: Option<i64>| {
        match (start, last_start) {
            (Some(s), Some(l)) if (s - l).abs() < 100 => burst += 1,
            _ => burst = 0,
        }
        last_start = start;
        burst
    };
    let mut lines: Vec<AnyElement> = Vec::new();
    for node in nodes {
        match node {
            TraceNode::Step(step) => {
                let tool = match &names {
                    Some(index) => index.get(step.id.as_str()).copied(),
                    None => tools.iter().rev().find(|tool| tool.tool_id == step.id),
                };
                let line_id = crate::turn::line_id(&group_id, &step.id);
                let running = step.status == StepStatus::Running;
                let shimmer = running && shimmers < MAX_SHIMMERS;
                shimmers += usize::from(shimmer);
                let b = next_burst(step.started_ms);
                let command = (step.kind == StepKind::Execute
                    && tool.is_some_and(|t| t.name != "script"))
                .then(|| tool.map(|t| t.detail.clone()).unwrap_or_default());
                let mut lc = LineCtx::new(line_id.clone(), tool.map_or("", |t| t.name.as_str()));
                lc.over = over(&line_id);
                lc.shimmer = shimmer;
                lc.burst = b;
                lc.command = command;
                lines.push(render_line(&step, lc, 0, rc));
            }
            TraceNode::Browsed(group) => {
                let first = group
                    .steps
                    .first()
                    .map(|s| s.id.clone())
                    .unwrap_or_default();
                let line_id = crate::turn::line_id(&group_id, &format!("browsed-{first}"));
                let mut parent =
                    TraceStep::plan(format!("browsed-{first}"), Vec::new(), group.status);
                parent.kind = StepKind::Browser;
                parent.browser = Some(crate::browser_trace::BrowserOp::Navigate);
                parent.subject = String::new();
                parent.body = StepBody::None;
                parent.started_ms = group.steps.iter().filter_map(|s| s.started_ms).min();
                parent.ended_ms = group.steps.iter().filter_map(|s| s.ended_ms).max();
                parent.children = group.steps.clone();
                let running = group.status == StepStatus::Running;
                let shimmer = running && shimmers < MAX_SHIMMERS;
                shimmers += usize::from(shimmer);
                let b = next_burst(parent.started_ms);
                let mut lc = LineCtx::new(line_id.clone(), "");
                lc.over = over(&line_id);
                lc.shimmer = shimmer;
                lc.burst = b;
                lc.title = Some(group.title.clone());
                lines.push(render_line(&parent, lc, 0, rc));
            }
            TraceNode::Explored(group) => {
                let first = group
                    .steps
                    .first()
                    .map(|s| s.id.clone())
                    .unwrap_or_default();
                let line_id = crate::turn::line_id(&group_id, &format!("explored-{first}"));
                let mut parent =
                    TraceStep::plan(format!("explored-{first}"), Vec::new(), group.status);
                parent.kind = StepKind::Search;
                parent.subject = String::new();
                parent.body = StepBody::None;
                parent.started_ms = group.steps.iter().filter_map(|s| s.started_ms).min();
                parent.ended_ms = group.steps.iter().filter_map(|s| s.ended_ms).max();
                parent.children = group.steps.clone();
                let running = group.status == StepStatus::Running;
                let shimmer = running && shimmers < MAX_SHIMMERS;
                shimmers += usize::from(shimmer);
                let b = next_burst(parent.started_ms);
                let mut lc = LineCtx::new(line_id.clone(), "");
                lc.over = over(&line_id);
                lc.shimmer = shimmer;
                lc.burst = b;
                lc.title = Some(group.title.clone());
                lines.push(render_line(&parent, lc, 0, rc));
            }
        }
    }
    div()
        .w_full()
        .ml(zpx(-INSET))
        .py(zpx(2.))
        .flex()
        .flex_col()
        .children(lines)
}

/// Thinking: "Thought" with its text behind a rail.
pub fn render_reasoning(
    item: &TranscriptRowItem,
    content: &str,
    expanded: bool,
    rc: &RowContext,
) -> gpui::Div {
    let mut step = TraceStep::plan(item.row_id().to_string(), Vec::new(), StepStatus::Done);
    step.kind = StepKind::Think;
    step.verb = crate::trace::verb_for(StepKind::Think, "think");
    step.subject = String::new();
    step.body = StepBody::Text(content.to_string());
    let mut lc = LineCtx::new(item.row_id().to_string(), "think");
    lc.over = Some(expanded);
    lc.row_toggle = true;
    div()
        .w_full()
        .ml(zpx(-INSET))
        .child(render_line(&step, lc, 0, rc))
}

/// The agent's plan. Open while any entry is in progress.
pub fn render_plan(
    item: &TranscriptRowItem,
    entries: &[PlanItem],
    live: bool,
    expanded: Option<bool>,
    rc: &RowContext,
) -> gpui::Div {
    let status = if live {
        StepStatus::Running
    } else {
        StepStatus::Done
    };
    let step = TraceStep::plan(item.row_id().to_string(), entries.to_vec(), status);
    let mut lc = LineCtx::new(item.row_id().to_string(), "plan");
    lc.over = expanded.or(Some(live));
    lc.shimmer = live;
    div()
        .w_full()
        .ml(zpx(-INSET))
        .py(zpx(2.))
        .child(render_line(&step, lc, 0, rc))
}

/// Shared chrome for the waiting loader and the live trace header. Only the
/// wording changes when the first agent-generated title arrives.
pub fn live_status_chrome(
    label: gpui::AnyElement,
    chevron: Option<f32>,
    t: keel_theme::Tokens,
    reduced: bool,
) -> gpui::Div {
    div()
        .h(zpx(LINE_H))
        .max_w_full()
        .px(zpx(4.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(6.))
        .font_family(crate::style::SANS)
        .t_small()
        .font_weight(gpui::FontWeight::NORMAL)
        .text_color(c(t.text_muted))
        .child(
            div()
                .flex_none()
                .size(zpx(14.))
                .flex()
                .items_center()
                .justify_center()
                .child(crate::motion::dot_grid(
                    c(t.text_muted),
                    "live-status-dots",
                    reduced,
                )),
        )
        .child(div().min_w_0().overflow_hidden().child(label))
        .children(chevron.map(|ch| {
            div().flex_none().text_color(c(t.text_faint)).child(
                Icon::ChevronDown
                    .el(zpx(9.5))
                    .with_transformation(gpui::Transformation::rotate(gpui::radians(
                        -std::f32::consts::FRAC_PI_2 * (1. - ch),
                    ))),
            )
        }))
}

/// A turn's steps, folded into an editorial byline.
pub fn render_turn_summary(
    item: &TranscriptRowItem,
    label: &str,
    _failed: bool,
    expanded: bool,
    live: bool,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let toggled_ms = rc
        .toggles
        .get(item.row_id())
        .map(|(_, at)| rc.now.saturating_duration_since(*at).as_secs_f32() * 1000.);
    let fold = Fold::at(expanded, toggled_ms, rc.reduced);
    let row_id = item.row_id().to_string();
    let on_action = rc.on_action.clone();
    let group: gpui::SharedString = format!("worked-{row_id}").into();
    if live {
        let words = fading_content(label, rc.step_from.as_ref(), rc, |text| {
            div().whitespace_nowrap().child(text.to_string())
        });
        return div().w_full().h(zpx(LINE_H)).flex().items_center().child(
            live_status_chrome(words, Some(fold.chevron), t, rc.reduced)
                .id(ElementId::Name(group.clone()))
                .group(group)
                .rounded(crate::style::r_sm())
                .cursor_pointer()
                .hover_fade(c(t.hover), None)
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .on_click(move |_, _, cx| {
                    on_action(
                        RowAction::Toggle {
                            row_id: row_id.clone(),
                        },
                        cx,
                    )
                }),
        );
    }
    let label_color = if expanded { t.text } else { t.text_muted };
    let mark = div()
        .flex_none()
        .text_color(c(t.success))
        .child(Icon::Check.el(zpx(10.5)))
        .into_any_element();
    div()
        .w_full()
        .h(zpx(LINE_H))
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .id(ElementId::Name(group.clone()))
                .group(group.clone())
                .role(gpui::Role::Button)
                .aria_label(label.to_owned())
                .aria_expanded(expanded)
                // The macOS bridge exposes value but not expanded.
                .when(cfg!(target_os = "macos"), |d| {
                    d.aria_value(if expanded { "Expanded" } else { "Collapsed" })
                })
                .focusable()
                .tab_stop(true)
                .focus_visible(move |style| {
                    style.shadow(vec![gpui::BoxShadow {
                        color: c(t.focus),
                        offset: gpui::point(zpx(0.), zpx(0.)),
                        blur_radius: zpx(0.),
                        spread_radius: zpx(1.),
                        inset: true,
                    }])
                })
                .h(zpx(LINE_H))
                .max_w_full()
                .px(zpx(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(6.))
                .rounded(crate::style::r_sm())
                .cursor_pointer()
                .hover_fade(c(t.hover), None)
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .on_click(move |_, _, cx| {
                    on_action(
                        RowAction::Toggle {
                            row_id: row_id.clone(),
                        },
                        cx,
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .size(zpx(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(mark),
                )
                .child(div().min_w_0().overflow_hidden().child(fading_label(
                    label,
                    label_color,
                    &group,
                    live.then_some(rc.step_from.as_ref()).flatten(),
                    rc,
                )))
                .child(
                    div()
                        .flex_none()
                        .text_color(c(t.text_faint))
                        .group_hover(group, |s| s.text_color(c(t.text_muted)))
                        .child(Icon::ChevronDown.el(zpx(9.5)).with_transformation(
                            gpui::Transformation::rotate(gpui::radians(
                                -std::f32::consts::FRAC_PI_2 * (1. - fold.chevron),
                            )),
                        )),
                ),
        )
}

/// The live line's wording changing. The old words leave upward and fade
/// in [`STEP_EXIT`]; the new ones rise [`STEP_RISE`] px into place in
/// [`STEP_ENTER`], starting [`STEP_DELAY`] in. The line's width glides
/// between the two wordings (ahead of the arrival when growing, after the
/// exit when shrinking), so no wording is clipped and nothing after it jumps.
#[derive(Clone, Debug, PartialEq)]
pub struct StepSwap {
    /// The wording leaving.
    pub from: String,
    pub at: std::time::Instant,
    /// Width retargets from its current value without restarting the fade.
    pub width_at: std::time::Instant,
    /// Where `from` was when the swap began: its opacity, and how far above
    /// its resting place (negative: below). A fresh swap starts at 1 and 0;
    /// one that interrupts an arrival starts where that arrival was.
    pub alpha: f32,
    pub lift: f32,
    pub enter_alpha: f32,
    pub enter_lift: f32,
    /// Measured widths (px): the line's when the swap began, and the new
    /// wording's. Unknown until the next frame measures them.
    pub from_w: Option<f32>,
    pub to_w: Option<f32>,
    /// Room opens before the new wording fades in. For a waiting title,
    /// keep the old words fully visible during this lead-in too.
    pub delay: std::time::Duration,
}

/// The new wording's fade-in, synchronized with container width glide.
pub const STEP_ENTER: std::time::Duration = std::time::Duration::from_millis(200);
/// The old wording leaves faster than the new one arrives.
pub const STEP_EXIT: std::time::Duration = std::time::Duration::from_millis(120);
/// Synchronized bloom: no disjoint width delay (eradicates "Ghost Boxing").
pub const STEP_DELAY: std::time::Duration = std::time::Duration::ZERO;
/// Whole swap: 200 ms unified ease.
pub const STEP_TOTAL: std::time::Duration = std::time::Duration::from_millis(200);
/// A wording replaced this soon was never readable: the next one takes its
/// place in the same swap instead of starting another.
pub const STEP_RETARGET: std::time::Duration = std::time::Duration::from_millis(60);
pub const STEP_RISE: f32 = 3.;

impl StepSwap {
    pub fn fresh(from: String, at: std::time::Instant, from_w: Option<f32>) -> Self {
        let delay = STEP_DELAY;
        Self {
            from,
            at,
            width_at: at,
            alpha: 1.,
            lift: 0.,
            enter_alpha: 0.,
            enter_lift: -STEP_RISE,
            from_w,
            to_w: None,
            delay,
        }
    }

    fn age_ms(&self, now: std::time::Instant) -> f32 {
        now.saturating_duration_since(self.at).as_secs_f32() * 1000.
    }

    /// Fade length for this swap: delay + enter.
    pub fn total(&self) -> std::time::Duration {
        self.delay + STEP_ENTER
    }

    /// Still moving at `now`.
    pub fn running(&self, now: std::time::Instant) -> bool {
        let total = self.total().max(STEP_EXIT);
        now.saturating_duration_since(self.at) < total
            || now.saturating_duration_since(self.width_at) < total
    }

    /// Eased progress of the arrival and of the exit.
    pub(super) fn progress(&self, now: std::time::Instant) -> (f32, f32) {
        let age = self.age_ms(now);
        let enter = STEP_ENTER.as_secs_f32() * 1000.;
        let exit = STEP_EXIT.as_secs_f32() * 1000.;
        let delay = self.delay.as_secs_f32() * 1000.;
        let tin_raw = ((age - delay) / enter).clamp(0., 1.);
        let tin = crate::motion::glide_curve(tin_raw);
        let tout = ease_out((age / exit).clamp(0., 1.));
        (tin, tout)
    }

    /// The arriving wording's opacity, lift and the line's width at `now`:
    /// where a swap that interrupts this one starts from.
    pub fn arrival_at(&self, now: std::time::Instant) -> (f32, f32, Option<f32>) {
        let (tin, _) = self.progress(now);
        let width = match (self.from_w, self.to_w) {
            (Some(a), Some(b)) => {
                let age = now.saturating_duration_since(self.width_at).as_secs_f32();
                let span = STEP_TOTAL.as_secs_f32();
                Some(a + (b - a) * crate::motion::glide_curve((age / span.max(1e-3)).clamp(0., 1.)))
            }
            (Some(a), None) => Some(a),
            (_, b) => b,
        };
        (
            self.enter_alpha + (1. - self.enter_alpha) * tin,
            self.enter_lift * (1. - tin),
            width,
        )
    }
}

/// Waiting titles retain their words while room opens for the first title.
pub fn is_placeholder_label(text: &str) -> bool {
    matches!(
        keel_proto::trim_progress_label(text),
        "Thinking" | "Working"
    )
}

/// The step name, swapping per [`StepSwap`]. The row masks the move, which
/// stays inside the line's 5 px of room, so no glyph is sliced. Reduced
/// motion keeps only the crossfade.
fn fading_label(
    label: &str,
    color: u32,
    group: &gpui::SharedString,
    swap: Option<&StepSwap>,
    rc: &RowContext,
) -> gpui::AnyElement {
    let t = rc.tokens;
    let word = |text: &str| {
        div()
            .t_small()
            .font_weight(gpui::FontWeight::NORMAL)
            .text_color(c(color))
            .whitespace_nowrap()
            .group_hover(group.clone(), |s| s.text_color(c(t.text)))
            .child(text.to_string())
    };
    fading_content(label, swap, rc, word)
}

fn fading_content(
    label: &str,
    swap: Option<&StepSwap>,
    rc: &RowContext,
    word: impl Fn(&str) -> gpui::Div,
) -> gpui::AnyElement {
    let swap = swap.filter(|s| s.from != label && s.running(rc.now));
    let Some(swap) = swap else {
        return word(label)
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .into_any_element();
    };
    let (_, tout) = swap.progress(rc.now);
    let rise = if rc.reduced { 0. } else { STEP_RISE };
    let (in_alpha, lift, _) = swap.arrival_at(rc.now);
    let in_lift = if rc.reduced { 0. } else { lift };
    let out_lift = if rc.reduced {
        0.
    } else {
        swap.lift + rise * tout
    };
    let out_alpha = swap.alpha * (1. - tout);
    let width = if rc.reduced {
        match (swap.from_w, swap.to_w) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (_, b) => b,
        }
    } else {
        swap.arrival_at(rc.now).2
    };
    // Line box is 16 px inside the 26 px row: 5 px of room each side.
    let rest = (LINE_H - crate::style::SMALL.line) / 2.;
    div()
        .relative()
        .min_w_0()
        .flex_shrink_1()
        .h(zpx(LINE_H))
        .overflow_hidden()
        .map(|d| match width {
            Some(w) => d.w(gpui::px(w)),
            // Not measured yet: the new wording sets the width.
            None => d.child(word(label).opacity(0.)),
        })
        .when(out_alpha > 0.01, |d| {
            d.child(
                word(&swap.from)
                    .absolute()
                    .left_0()
                    .top(zpx(rest - out_lift))
                    .opacity(out_alpha),
            )
        })
        .child(
            word(label)
                .absolute()
                .left_0()
                .top(zpx(rest - in_lift))
                .opacity(in_alpha),
        )
        .into_any_element()
}

/// A spawned subagent: "Running explore agent", live active step or concise
/// completion stats, and `↗` to drill into its session.
pub fn render_subagent(
    item: &TranscriptRowItem,
    subagent_id: &str,
    name: &str,
    state: &str,
    summary: &str,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let status = match state {
        "running" | "" => StepStatus::Running,
        "error" | "failed" | "errored" => StepStatus::Error,
        "cancelled" | "interrupted" => StepStatus::Cancelled,
        _ => StepStatus::Done,
    };
    let mut step = TraceStep::plan(item.row_id().to_string(), Vec::new(), status);
    step.kind = StepKind::Subagent;
    step.verb = crate::trace::verb_for(StepKind::Subagent, "agent");
    let label = name.trim();
    let live = rc.subagent_info.get(subagent_id);
    // A fresh subagent the main agent summoned (`spawn_subagents`): titled by
    // its brief, with live elapsed time and tool count.
    let fresh = label == FRESH_SUBAGENT;
    step.subject = if fresh {
        String::new()
    } else if label.is_empty() || keel_proto::bots::bot_id_from_subagent(label).is_some() {
        "subagent".into()
    } else if label.ends_with("agent") {
        label.to_string()
    } else {
        format!("{label} agent")
    };
    let compact = |raw: &str, max_chars: usize| -> String {
        let single = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if single.chars().count() <= max_chars {
            single
        } else {
            let head: String = single.chars().take(max_chars.saturating_sub(1)).collect();
            format!("{head}…")
        }
    };
    step.description = if fresh {
        Some(fresh_stats(status, live, summary, rc.now_ms))
    } else {
        match status {
            StepStatus::Running => live
                .and_then(|info| {
                    if !info.active_tool.trim().is_empty() {
                        Some(compact(&info.active_tool, 46))
                    } else if !info.description.trim().is_empty() {
                        Some(compact(&info.description, 46))
                    } else {
                        None
                    }
                })
                .or_else(|| (!summary.trim().is_empty()).then(|| compact(summary, 46))),
            StepStatus::Done | StepStatus::Cancelled => {
                let stats = live.and_then(|info| {
                    let mut bits = Vec::new();
                    if info.turns > 0 {
                        bits.push(if info.turns == 1 {
                            "1 turn".to_string()
                        } else {
                            format!("{} turns", info.turns)
                        });
                    }
                    if let Some(ms) = info.duration_ms {
                        bits.push(format_short_duration(ms));
                    }
                    (!bits.is_empty()).then(|| bits.join(" · "))
                });
                stats.or_else(|| {
                    live.filter(|i| !i.description.trim().is_empty())
                        .map(|i| compact(&i.description, 46))
                        .or_else(|| (!summary.trim().is_empty()).then(|| compact(summary, 46)))
                })
            }
            StepStatus::Error => live
                .and_then(|i| i.duration_ms.map(format_short_duration))
                .or_else(|| Some("failed".to_string())),
            StepStatus::Pending => None,
        }
    };
    step.body = if status == StepStatus::Error && !summary.is_empty() {
        StepBody::Output {
            tail: summary.to_string(),
            error: true,
        }
    } else {
        StepBody::None
    };
    let id = subagent_id.to_string();
    let on_action = rc.on_action.clone();
    let mut lc = LineCtx::new(item.row_id().to_string(), "agent");
    lc.shimmer = status == StepStatus::Running;
    if fresh {
        let title = live
            .map(|info| info.description.as_str())
            .filter(|d| !d.trim().is_empty())
            .unwrap_or(summary);
        lc.title = Some(if title.trim().is_empty() {
            "Subagent".to_string()
        } else {
            compact(title, 60)
        });
    }
    lc.leading_px = 16.;
    // Completed rows use the standard status icon.
    lc.leading_icon = (status == StepStatus::Running).then(|| {
        div()
            .size(zpx(14.))
            .flex()
            .items_center()
            .justify_center()
            .child(crate::motion::dot_grid(
                c(t.text_muted),
                format!("subagent-dots-{subagent_id}"),
                rc.reduced,
            ))
            .into_any_element()
    });
    let line = render_line(&step, lc, 0, rc);
    let stop = (fresh && status == StepStatus::Running).then(|| {
        let on_stop = rc.on_action.clone();
        let stop_id = id.clone();
        div()
            .id(ElementId::Name(format!("subagent-stop-{id}").into()))
            .size(zpx(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(crate::style::r_sm())
            .cursor_pointer()
            .text_color(c(t.text_faint))
            .hover(|s| s.text_color(c(t.text)))
            .hover_fade(c(t.hover), None)
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                on_stop(
                    RowAction::StopSubagent {
                        subagent_id: stop_id.clone(),
                    },
                    cx,
                )
            })
            .child(Icon::Stop.el(zpx(10.)))
    });
    let group: gpui::SharedString = format!("sub-{id}").into();
    div().w_full().ml(zpx(-INSET)).child(
        div()
            .id(ElementId::Name(format!("subagent-{id}").into()))
            .hover_probe(group.clone())
            .group(group.clone())
            .relative()
            .w_full()
            .pr(zpx(20.))
            .rounded(crate::style::r_md())
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .on_click(move |_, _, cx| {
                on_action(
                    RowAction::OpenSubagent {
                        subagent_id: id.clone(),
                    },
                    cx,
                )
            })
            .child(line)
            .child(reveal_on_hover(
                "external-reveal",
                group,
                0.,
                1.,
                div()
                    .absolute()
                    .top_0()
                    .right(zpx(INSET))
                    .h(zpx(LINE_H))
                    .flex()
                    .items_center()
                    .gap(zpx(4.))
                    .text_color(c(t.text_faint))
                    .children(stop)
                    .child(Icon::External.el(zpx(12.))),
            )),
    )
}

/// `spawn_subagents` names every fresh subagent this.
const FRESH_SUBAGENT: &str = "subagent";

/// A fresh subagent's trailing facts: what it's doing, how long, how many
/// tool calls. Running time counts up from its start.
fn fresh_stats(
    status: StepStatus,
    live: Option<&crate::transcript::SubagentInlineInfo>,
    summary: &str,
    now_ms: i64,
) -> String {
    let mut bits: Vec<String> = Vec::new();
    let tools = live.map_or(0, |info| info.tools);
    match status {
        StepStatus::Running | StepStatus::Pending => {
            let doing = live
                .map(|info| info.active_tool.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty());
            bits.push(match doing {
                Some(doing) if doing.chars().count() > 40 => {
                    format!("{}…", doing.chars().take(39).collect::<String>())
                }
                Some(doing) => doing,
                None if tools > 0 => "working".into(),
                None => "starting".into(),
            });
            if let Some(start) = live.map(|info| info.created_at).filter(|ms| *ms > 0) {
                bits.push(format_elapsed((now_ms - start).max(0) as u64));
            }
        }
        StepStatus::Done | StepStatus::Cancelled | StepStatus::Error => {
            if status == StepStatus::Error {
                bits.push("failed".into());
            } else if status == StepStatus::Cancelled {
                bits.push("stopped".into());
            }
            if let Some(ms) = live.and_then(|info| info.duration_ms) {
                bits.push(format_short_duration(ms));
            } else if bits.is_empty() && !summary.trim().is_empty() {
                bits.push("done".into());
            }
        }
    }
    if tools > 0 {
        bits.push(if tools == 1 {
            "1 tool".into()
        } else {
            format!("{tools} tools")
        });
    }
    bits.join(" · ")
}

/// Whole seconds while it runs, so the count doesn't flicker tenths.
fn format_elapsed(ms: u64) -> String {
    let secs = ms / 1_000;
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

/// The header over subagents started together. Running: "Running 3
/// subagents"; done: a check and "3 subagents done" (failures named). A
/// click opens or closes the member rows (`{id}=1` / `=0`).
pub fn render_subagent_group(
    item: &TranscriptRowItem,
    count: usize,
    failed: usize,
    stopped: usize,
    running: bool,
    expanded: bool,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let row_id = item.row_id().to_string();
    let toggled_ms = rc
        .toggles
        .get(&row_id)
        .map(|(_, at)| rc.now.saturating_duration_since(*at).as_secs_f32() * 1000.);
    let fold = Fold::at(expanded, toggled_ms, rc.reduced);
    let mut label = if running {
        format!("Running {count} subagents")
    } else {
        format!("{count} subagents done")
    };
    if failed > 0 {
        label.push_str(&format!(" · {failed} failed"));
    }
    if stopped > 0 {
        label.push_str(&format!(" · {stopped} stopped"));
    }
    let on_action = rc.on_action.clone();
    let choice = format!("{row_id}={}", if expanded { 0 } else { 1 });
    let group: gpui::SharedString = format!("subs-{row_id}").into();
    let mark = (!running).then(|| {
        let (icon, color) = if failed > 0 {
            (Icon::Alert, t.danger)
        } else {
            (Icon::Check, t.success)
        };
        div()
            .flex_none()
            .size(zpx(14.))
            .flex()
            .items_center()
            .justify_center()
            .text_color(c(color))
            .child(icon.el(zpx(10.5)))
    });
    let label_color = if expanded { t.text } else { t.text_muted };
    div().w_full().h(zpx(LINE_H)).flex().items_center().child(
        div()
            .id(ElementId::Name(group.clone()))
            .group(group.clone())
            .h(zpx(LINE_H))
            .max_w_full()
            .px(zpx(4.))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(6.))
            .rounded(crate::style::r_sm())
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .on_click(move |_, _, cx| {
                on_action(
                    RowAction::Toggle {
                        row_id: choice.clone(),
                    },
                    cx,
                )
            })
            .children(mark)
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family(crate::style::SANS)
                    .t_small()
                    .text_color(c(label_color))
                    .child(label),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(c(t.text_faint))
                    .group_hover(group, |s| s.text_color(c(t.text_muted)))
                    .child(Icon::ChevronDown.el(zpx(9.5)).with_transformation(
                        gpui::Transformation::rotate(gpui::radians(
                            -std::f32::consts::FRAC_PI_2 * (1. - fold.chevron),
                        )),
                    )),
            ),
    )
}

fn format_short_duration(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        let secs = ms / 1_000;
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

/// The row has a running step or a transition still settling.
pub fn row_animating_at(item: &TranscriptRowItem, now_ms: i64) -> bool {
    use crate::markdown::TranscriptBlock;
    match &item.block {
        TranscriptBlock::ToolGroup { tools, .. } => tools_animating(tools, now_ms),
        TranscriptBlock::Plan { live, .. } => *live,
        TranscriptBlock::Subagent { state, .. } => state == "running",
        TranscriptBlock::SubagentGroup { running, .. } => *running,
        TranscriptBlock::TurnSummary { live: true, .. } => true,
        _ => false,
    }
}

/// Wall-clock ms, the timebase tool timings use.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn tools_animating(tools: &[ToolEntry], now_ms: i64) -> bool {
    tools.iter().any(|t| {
        t.is_live()
            || t.ended_ms
                .is_some_and(|e| now_ms - e < TRANSITION_WINDOW_MS)
            || t.started_ms.is_some_and(|s| {
                now_ms - s < (ENTER_MS + STAGGER_MS * STAGGER_CAP as f32) as i64 + 40
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_lines_use_a_book_or_a_pen() {
        let step = TraceStep::from(&ToolEntry {
            tool_id: "m".into(),
            name: "memory_read".into(),
            state: "done".into(),
            ..ToolEntry::default()
        });
        assert_eq!(icon_for(&step, "memory_read"), Icon::BookOpen);
        assert_eq!(icon_for(&step, "memory_write"), Icon::PenLine);
        assert_eq!(icon_for(&step, "mcp__keel__memory_write"), Icon::PenLine);
    }

    #[test]
    fn fold_glides_open_and_eases_closed() {
        let start = Fold::at(true, Some(0.), false);
        assert!(start.height < 1e-3);
        let mid = Fold::at(true, Some(160.), false);
        assert!(
            mid.height > 0.5 && mid.height < 1.,
            "glide leads: {}",
            mid.height
        );
        assert!(Fold::at(true, Some(OPEN_MS), false).settled());
        let closing = Fold::at(false, Some(CLOSE_MS / 2.), false);
        assert!(
            closing.height > 0.05 && closing.height < 0.3,
            "ease-out is mostly closed at half time: {}",
            closing.height
        );
        assert!(Fold::at(false, Some(CLOSE_MS), false).settled());
        assert!(!Fold::at(false, Some(CLOSE_MS), false).visible());
        // No stamp: rest.
        assert!(Fold::at(true, None, false).settled());
    }

    #[test]
    fn reduced_motion_cuts_trace_height_opacity_and_chevron_at_frame_zero() {
        assert_eq!(Fold::at(true, Some(0.), true), Fold::rest(true));
        assert_eq!(Fold::at(false, Some(0.), true), Fold::rest(false));
        assert_eq!(entry(0., 3, true), (1., 0.));
    }

    #[test]
    fn shimmer_sweeps_then_rests() {
        assert_eq!(shimmer_left(0., 0.), Some(-0.6));
        let end = shimmer_left(1399., 0.).unwrap();
        assert!(end > 0.99);
        assert_eq!(shimmer_left(1500., 0.), None);
        assert_eq!(shimmer_left(1800., 0.), Some(-0.6));
    }

    #[test]
    fn glyph_shimmer_eases_through_and_rests() {
        let half = glyph_half_width(20);
        assert!((half - 0.3).abs() < 1e-6);
        assert_eq!(glyph_half_width(200), 0.12);
        assert_eq!(glyph_half_width(3), 0.45);
        // Starts and ends one half-width outside the text: no hard entry.
        assert!((glyph_center(0., 0., half).unwrap() + half).abs() < 1e-6);
        assert!((glyph_center(1499.9, 0., half).unwrap() - (1. + half)).abs() < 1e-3);
        // Eased: slow at the ends, quick in the middle.
        let early = glyph_center(150., 0., half).unwrap() - glyph_center(0., 0., half).unwrap();
        let mid = glyph_center(825., 0., half).unwrap() - glyph_center(675., 0., half).unwrap();
        assert!(mid > early * 2., "{early} {mid}");
        // A short rest, then again (period 1.9 s).
        assert_eq!(glyph_center(1600., 0., half), None);
        assert!(glyph_center(1900., 0., half).is_some());
        // Soft falloff: full at the center, smooth to nothing at the edge.
        assert_eq!(glyph_weight(0.5, 0.5, 0.2), 1.);
        assert!((glyph_weight(0.6, 0.5, 0.2) - 0.5).abs() < 1e-6);
        assert_eq!(glyph_weight(0.7, 0.5, 0.2), 0.);
        assert!(glyph_weight(0.69, 0.5, 0.2) < 0.01);
        // Peak color stays below the full text color.
        let base = gpui::hsla(0., 0., 0.5, 1.);
        let peak = gpui::hsla(0., 0., 1., 1.);
        let top = lerp_color(base, peak, GLYPH_PEAK);
        assert!(top.l > 0.9 && top.l < 0.95, "{top:?}");
    }

    #[test]
    fn dot_breathes_in_range() {
        for ms in (0..3200).step_by(100) {
            let o = dot_opacity(ms as f32, 0.);
            assert!((0.35..=1.0).contains(&o));
        }
    }

    #[test]
    fn entry_staggers_and_lands() {
        assert!(entry(0., 0, false).0 < 1e-3);
        assert_eq!(entry(ENTER_MS, 0, false), (1., 0.));
        assert!(entry(ENTER_MS, 2, false).0 < 1.);
        assert_eq!(entry(ENTER_MS + 120., 9, false), (1., 0.));
        // Rises 5 px and eases out: most of the way early.
        assert!((entry(0., 0, false).1 - 5.).abs() < 1e-3);
        assert!(entry(ENTER_MS / 2., 0, false).0 > 0.7);
        // The stagger caps at three lines.
        assert_eq!(entry(ENTER_MS + 90., 7, false), (1., 0.));
        // Height opens over 200 ms; reduced motion doesn't glide it.
        assert!(entry_height(0., 0, false) < 1e-3);
        assert_eq!(entry_height(200., 0, false), 1.);
        assert_eq!(entry_height(0., 0, true), 1.);
    }

    fn step(status: StepStatus, ended: Option<i64>) -> TraceStep {
        let mut s = TraceStep::plan("x", Vec::new(), status);
        s.kind = StepKind::Execute;
        s.body = StepBody::Output {
            tail: "out".into(),
            error: status == StepStatus::Error,
        };
        s.ended_ms = ended;
        s
    }

    #[test]
    fn streamed_output_defaults_to_closed_and_opens_on_user_or_error() {
        // Minimized on default when running and when done
        assert!(!line_fold(&step(StepStatus::Running, None), None, None, 0, false).open);
        assert!(
            !line_fold(
                &step(StepStatus::Done, Some(1_000)),
                None,
                None,
                1_300,
                false
            )
            .open
        );
        assert!(
            !line_fold(
                &step(StepStatus::Done, Some(1_000)),
                None,
                None,
                3_000,
                false
            )
            .visible()
        );
        // The user's choice wins (can be opened manually while running or done)
        assert!(line_fold(&step(StepStatus::Running, None), Some(true), None, 0, false).open);
        assert!(
            line_fold(
                &step(StepStatus::Done, Some(1_000)),
                Some(true),
                None,
                3_000,
                false
            )
            .open
        );
        // Error auto-opens
        assert!(
            line_fold(
                &step(StepStatus::Error, Some(1_000)),
                None,
                None,
                3_000,
                false
            )
            .open
        );
    }

    #[test]
    fn titles_split_verb_and_subject() {
        let mut s = TraceStep::plan("x", Vec::new(), StepStatus::Done);
        s.kind = StepKind::Execute;
        s.verb = crate::trace::verb_for(StepKind::Execute, "bash");
        s.subject = "pnpm test".into();
        // No label: title joins verb + subject and splits the subject out.
        assert_eq!(split_title(&s), ("Ran".into(), "pnpm test".into()));
        s.label = "Running the test suite".into();
        assert_eq!(
            split_title(&s),
            ("Running the test suite".into(), String::new())
        );
        s.status = StepStatus::Error;
        assert_eq!(
            split_title(&s),
            ("Running the test suite".into(), String::new())
        );
    }

    #[test]
    fn long_paths_keep_the_file_name() {
        let p = "crates/ui/src/view/very/deep/nested/folder/structure/that/goes/on/transcript.rs";
        let short = middle_ellipsis(p, 40);
        assert!(
            short.ends_with("/transcript.rs") && short.contains('…') && short.chars().count() <= 40,
            "{short}"
        );
    }

    #[test]
    fn script_shows_command_results_once_and_keeps_distinct_summaries() {
        let mut tools = [
            ToolEntry {
                tool_id: "task".into(),
                name: "script".into(),
                state: "done".into(),
                output_tail: "exit: 1".into(),
                ..ToolEntry::default()
            },
            ToolEntry {
                tool_id: "task/script/1".into(),
                name: "bash".into(),
                state: "error".into(),
                output_tail: "exit: 1\nstdout:\nStarted\nstderr:\nSyntaxError: invalid syntax"
                    .into(),
                ..ToolEntry::default()
            },
        ];
        let steps = build_tool_steps(&tools);
        let parent = &steps[0].0;
        assert_eq!(parent.body, StepBody::None);
        assert!(
            matches!(&parent.children[0].body, StepBody::Output { tail, error: true }
            if tail == "Command failed (exit code 1)\nStarted\n\nError output:\nSyntaxError: invalid syntax")
        );
        tools[0].output_tail = "Created the slides".into();
        tools[1].state = "done".into();
        tools[1].output_tail = "exit: 0\nstdout:\ndeck.pptx".into();
        let steps = build_tool_steps(&tools);
        let parent = &steps[0].0;
        assert!(
            matches!(&parent.body, StepBody::Output { tail, .. } if tail == "Created the slides")
        );
        assert!(
            matches!(&parent.children[0].body, StepBody::Output { tail, error: false }
            if tail == "Command succeeded\ndeck.pptx")
        );
    }

    #[test]
    fn single_tool_keeps_its_generated_label_and_output() {
        for state in ["running", "done", "error"] {
            let tool = ToolEntry {
                tool_id: "call-1".into(),
                name: "script".into(),
                label: "Reading the project".into(),
                state: state.into(),
                output_tail: "result".into(),
                ..Default::default()
            };
            let expected = build_tool_steps(std::slice::from_ref(&tool)).remove(0).0;
            assert_eq!(tool_nodes(&[tool]), vec![TraceNode::Step(expected)]);
        }
    }

    #[test]
    fn script_children_nest_under_parent_script_step() {
        let tools = vec![
            ToolEntry {
                tool_id: "call_1".into(),
                name: "script".into(),
                state: "done".into(),
                label: "Reading and updating config".into(),
                kind: "execute".into(),
                started_ms: Some(100),
                ended_ms: Some(250),
                output_tail: "updated".into(),
                ..ToolEntry::default()
            },
            ToolEntry {
                tool_id: "call_1/script/1".into(),
                name: "read".into(),
                state: "done".into(),
                detail: "Cargo.toml".into(),
                summary: "result retained inside script".into(),
                kind: "read".into(),
                ..ToolEntry::default()
            },
            ToolEntry {
                tool_id: "call_1/script/2".into(),
                name: "edit".into(),
                state: "error".into(),
                detail: "src/lib.rs".into(),
                summary: "result retained inside script".into(),
                kind: "edit".into(),
                ..ToolEntry::default()
            },
            ToolEntry {
                tool_id: "orphan/script/1".into(),
                name: "read".into(),
                state: "done".into(),
                detail: "README.md".into(),
                kind: "read".into(),
                ..ToolEntry::default()
            },
        ];
        let steps = build_tool_steps(&tools);
        assert_eq!(steps.len(), 2);
        let (parent, name) = &steps[0];
        assert_eq!(name, "script");
        assert_eq!(parent.title(), "Reading and updating config");
        assert_eq!(parent.children.len(), 2);
        assert_eq!(parent.children[0].id, "call_1/script/1");
        assert!(
            matches!(&parent.children[0].body, StepBody::Output { tail, .. }
            if tail.contains("didn’t save"))
        );
        assert_eq!(parent.children[1].id, "call_1/script/2");
        assert_eq!(
            parent.description.as_deref(),
            Some("2 calls · 1 failed · 150ms")
        );
        assert!(has_body(parent));
        assert_eq!(steps[1].0.id, "orphan/script/1");
    }

    #[test]
    fn openai_6_model_detection_matches_gpt6_family_only() {
        assert!(is_openai_6_model("gpt-6-luna"));
        assert!(is_openai_6_model("openai/gpt-6-luna"));
        assert!(is_openai_6_model("openai/gpt-6.2-astra"));
        assert!(is_openai_6_model("openai-codex/gpt-6.1-terra"));
        assert!(is_openai_6_model("GPT-6-Sol"));
        assert!(!is_openai_6_model("openai/gpt-5.6-luna"));
        assert!(!is_openai_6_model("openai/gpt-5"));
        assert!(!is_openai_6_model("anthropic/claude-opus-4-6"));
        assert!(!is_openai_6_model(""));
    }

    #[test]
    fn thought_highlight_style_skips_bold_when_disallowed() {
        let span = crate::markdown::InlineSpan {
            range: 0..8,
            style: crate::markdown::InlineStyle {
                bold: true,
                italic: false,
                strike: false,
                code: false,
            },
            link: None,
            frame_link: None,
        };
        let t = keel_theme::Tokens::dark();
        let bold = thought_highlight_style(&span, t, true).expect("bold highlight");
        assert_eq!(bold.font_weight, Some(gpui::FontWeight::SEMIBOLD));
        assert!(thought_highlight_style(&span, t, false).is_none());

        let bold_italic = crate::markdown::InlineSpan {
            range: 0..8,
            style: crate::markdown::InlineStyle {
                bold: true,
                italic: true,
                strike: false,
                code: false,
            },
            link: None,
            frame_link: None,
        };
        let plain_italic = thought_highlight_style(&bold_italic, t, false).expect("italic remains");
        assert_eq!(plain_italic.font_weight, None);
        assert_eq!(plain_italic.font_style, Some(gpui::FontStyle::Italic));
    }
}
