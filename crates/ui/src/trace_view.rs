//! Trace lines in the chat: tool calls, thinking, plans, subagents and past
//! turns, each one line with an icon, a title and an optional description.
//!
//! Motion is timestamp-driven: every progress value here is computed from
//! `rc.now` against a stored instant (a toggle, a tool's start or end), and
//! the view's motion ticker repaints while any of those windows is open.
//! Standalone activity outside a trace uses one repaint animation.

use crate::hover_fade::{HoverFadeExt, reveal_on_hover};
use gpui::{
    Animation, AnimationExt, AnyElement, Element, ElementId, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};

use crate::code_block::{self, CodeAction, CodeBlockProps, CodeSize, CodeVariant, LineVariant};
use crate::icons::Icon;
use crate::markdown::ToolEntry;
use crate::motion::ease_out;
use crate::style::{KeelStyled, MONO, c, zpx};
use crate::trace::{PlanItem, StepBody, StepKind, StepStatus, TraceNode, TraceStep};
use crate::transcript::{RowAction, RowContext, TranscriptRowItem};

/// Line height (spec D4).
pub const LINE_H: f32 = 26.;
/// Same font size as chat prose, with tighter leading for one-line activity.
pub const ACTIVITY_TITLE: crate::style::TypeStep = crate::style::TypeStep {
    size: crate::style::READING.size,
    line: crate::style::BODY.line,
    weight: gpui::FontWeight::NORMAL,
};
/// The hover pill reaches this far into the gutter; content stays on the
/// prose edge.
pub const INSET: f32 = 8.;
/// Expand / collapse / line entry, ms.
pub const OPEN_MS: f32 = crate::motion::FOLD_OPEN.as_millis() as f32;
/// Closing is quicker than opening.
pub const CLOSE_MS: f32 = crate::motion::FOLD_CLOSE.as_millis() as f32;
/// Direct manipulation has a shorter budget than automatic reveals.
pub const TRACE_OPEN: std::time::Duration = std::time::Duration::from_millis(180);
pub const TRACE_CLOSE: std::time::Duration = std::time::Duration::from_millis(120);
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

    fn towards(self, open: bool, ms: f32) -> Self {
        let target = if open { 1. } else { 0. };
        let sample = |from: f32, duration| {
            let t = crate::motion::ease_out_strong(progress(ms, duration));
            from + (target - from) * t
        };
        Self {
            open,
            height: sample(
                self.height,
                if open { TRACE_OPEN } else { TRACE_CLOSE }.as_millis() as f32,
            ),
            opacity: sample(self.opacity, if open { 160. } else { 100. }),
            chevron: sample(
                self.chevron,
                crate::motion::fold_duration(open, true).as_millis() as f32,
            ),
        }
    }

    fn manual(id: &str, open: bool, rc: &RowContext) -> Self {
        rc.toggles
            .get(id)
            .filter(|stamp| !rc.reduced && stamp.open == open)
            .map_or_else(|| Self::rest(open), |stamp| stamp.sample(rc.now))
    }

    /// Body painted this frame (fully closed paints nothing).
    pub fn visible(&self) -> bool {
        self.height > 0.001 || self.open
    }

    pub fn settled(&self) -> bool {
        (self.height - if self.open { 1. } else { 0. }).abs() < 0.001
    }
}

/// Preserve all three channels when a pointer reverses a disclosure.
#[derive(Clone, Copy, Debug)]
pub struct ToggleStamp {
    pub generation: u64,
    pub at: std::time::Instant,
    pub open: bool,
    from: Fold,
}

impl ToggleStamp {
    pub fn new(
        generation: u64,
        at: std::time::Instant,
        open: bool,
        previous: Option<&Self>,
    ) -> Self {
        let from = previous.map_or_else(|| Fold::rest(!open), |stamp| stamp.sample(at));
        Self {
            generation,
            at,
            open,
            from,
        }
    }

    pub fn sample(&self, now: std::time::Instant) -> Fold {
        self.from.towards(
            self.open,
            now.saturating_duration_since(self.at).as_secs_f32() * 1000.,
        )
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

fn shared_builtin_icon(step: &TraceStep) -> Option<Icon> {
    if let Some(icon) = step.builtin_icon {
        return Some(icon);
    }
    let (first, rest) = step.children.split_first()?;
    let icon = shared_builtin_icon(first)?;
    rest.iter()
        .all(|child| shared_builtin_icon(child) == Some(icon))
        .then_some(icon)
}

fn icon_for(step: &TraceStep, name: &str) -> Icon {
    if let Some(icon) = shared_builtin_icon(step) {
        return icon;
    }
    if name == "script" && !step.children.is_empty() {
        if step
            .children
            .iter()
            .any(|child| child.kind == StepKind::Edit)
        {
            return Icon::FilePen;
        }
        if step
            .children
            .iter()
            .all(|child| child.kind == StepKind::Read)
        {
            return Icon::FileText;
        }
        if step
            .children
            .iter()
            .all(|child| matches!(child.kind, StepKind::Read | StepKind::Search))
        {
            return Icon::Search;
        }
    }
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
/// with literal command text set apart from the surrounding UI label.
fn split_title(step: &TraceStep) -> (String, String) {
    let title = step.title();
    let subject = step.subject.trim();
    if !subject.is_empty() && title.ends_with(subject) && title.len() > subject.len() {
        let head = title[..title.len() - subject.len()].trim_end().to_string();
        return (head, subject.to_string());
    }
    (title, String::new())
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
    /// Burst index for the entry stagger.
    pub burst: usize,
    /// The command the output belongs to (execute lines prefix `$ cmd`).
    pub command: Option<String>,
    /// A title not derived from the step ("Explored 4 files").
    pub title: Option<String>,
    /// The row's own `expanded` is the open state: a click sends the plain
    /// row id (thinking, plans) instead of a `{line}=0/1` choice.
    pub row_toggle: bool,
    /// Lookups retain their original IDs when a third call creates a group.
    pub lookup_group: Option<&'a str>,
}

impl<'a> LineCtx<'a> {
    pub fn new(line_id: String, name: &'a str) -> Self {
        Self {
            line_id,
            name,
            over: None,
            burst: 0,
            command: None,
            title: None,
            row_toggle: false,
            lookup_group: None,
        }
    }
}

/// Shared pointer, keyboard and accessibility behavior for trace disclosures.
fn disclosure_button(
    button: gpui::Stateful<gpui::Div>,
    label: String,
    row_id: String,
    expanded: bool,
    rc: &RowContext,
) -> gpui::Stateful<gpui::Div> {
    let t = rc.tokens;
    let click = rc.on_action.clone();
    let accessible = click.clone();
    let accessible_id = row_id.clone();
    button
        .cursor_pointer()
        .role(gpui::Role::Button)
        .aria_label(label)
        .aria_expanded(expanded)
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
        .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
            accessible(
                RowAction::ToggleInstant {
                    row_id: accessible_id.clone(),
                },
                cx,
            );
        })
        // GPUI emits a click on Enter/Space release. A separate key-down
        // listener would risk toggling twice on a single press.
        .on_click(move |event, _, cx| {
            let row_id = row_id.clone();
            let action = match event {
                gpui::ClickEvent::Keyboard(_) => RowAction::ToggleInstant { row_id },
                _ => RowAction::Toggle { row_id },
            };
            click(action, cx);
        })
}

fn trace_track(t: keel_theme::Tokens) -> gpui::Div {
    div().w_full().pl(zpx(20.)).relative().child(
        div()
            .absolute()
            .left(zpx(11.))
            .top_0()
            .bottom_0()
            .w(zpx(1.))
            .bg(c(t.border)),
    )
}

pub fn render_notes(
    item: &TranscriptRowItem,
    count: usize,
    expanded: bool,
    rc: &RowContext,
) -> gpui::Div {
    let label = format!(
        "{} {count} note{} in context",
        if expanded { "Hide" } else { "Show" },
        if count == 1 { "" } else { "s" }
    );
    let id = item.row_id().to_owned();
    let button = div()
        .id(ElementId::Name(id.clone().into()))
        .w_full()
        .h(zpx(LINE_H))
        .flex()
        .items_center()
        .px(zpx(INSET))
        .rounded(crate::style::r_sm())
        .hover_fade(c(rc.tokens.hover), None)
        .t_small()
        .text_color(c(rc.tokens.text_muted))
        .child(label.clone());
    trace_track(rc.tokens).child(disclosure_button(button, label, id, expanded, rc))
}

pub fn render_line(step: &TraceStep, lc: LineCtx, depth: usize, rc: &RowContext) -> AnyElement {
    let t = rc.tokens;
    let now_ms = rc.now_ms;
    let expandable = has_body(step);
    let fold = if expandable {
        lc.over.map_or_else(
            || line_fold(step, None, None, now_ms, rc.reduced),
            |open| Fold::manual(&lc.line_id, open, rc),
        )
    } else {
        Fold::rest(false)
    };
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
    let duration = step
        .started_ms
        .zip(step.ended_ms)
        .filter(|_| expandable && !matches!(step.status, StepStatus::Pending | StepStatus::Running))
        .map(|(start, end)| crate::trace::format_duration(end.saturating_sub(start).max(0) as u64));
    let description = step.description.clone().and_then(|text| {
        if Some(&text) == duration.as_ref() {
            return None;
        }
        if let Some(time) = &duration
            && let Some(prefix) = text.strip_suffix(&format!(" · {time}"))
        {
            return Some(prefix.to_owned());
        }
        Some(text)
    });

    // Running to done: the old title and indicator fade out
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
    let elapsed = rc.now.saturating_duration_since(rc.clock_epoch);
    let label_elapsed = rc.now.saturating_duration_since(rc.run_at.unwrap_or(rc.clock_epoch));
    let running = step.status == StepStatus::Running;
    let icon = div()
        .relative()
        .flex_none()
        .size(zpx(16.))
        .flex()
        .items_center()
        .justify_center()
        .text_color(c(icon_color))
        .when(running, |d| {
            d.child(activity_dots(c(icon_color), elapsed, rc.reduced))
        })
        .when(!running, |d| {
            d.child(
                div()
                    .opacity(if was.is_some() { settle } else { 1. })
                    .child(icon_for(step, lc.name).el(zpx(14.))),
            )
        })
        .when(was.is_some(), |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(1. - settle)
                    .child(activity_dots(c(t.text_muted), elapsed, rc.reduced)),
            )
        });

    let command = step.kind == StepKind::Execute;
    let shown_subject = |subject: &str| {
        if matches!(
            step.kind,
            StepKind::Read | StepKind::Edit | StepKind::Delete | StepKind::Move
        ) {
            middle_ellipsis(subject, 64)
        } else {
            subject.to_string()
        }
    };
    let title_row = |head: String, subject_text: String, head_color: u32, subject_color: u32, active: bool| {
        div()
            .flex()
            .flex_row()
            .items_baseline()
            .gap(zpx(4.))
            .type_step(ACTIVITY_TITLE)
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(head_color))
                    .child(live_activity_word(
                        &head, label_elapsed, c(head_color), c(t.text), rc.reduced || !active,
                    )),
            )
            .when(!subject_text.is_empty(), |d| {
                d.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(c(subject_color))
                        .when(command, |d| d.font_family(MONO).text_size(zpx(11.5)))
                        .child(live_activity_word(
                            &subject_text, label_elapsed, c(subject_color), c(t.text),
                            rc.reduced || !active || command,
                        )),
                )
            })
    };
    let subject_text = shown_subject(&subject);
    let fading = was_title.is_some();
    let label_swap = rc.tool_from.get(&step.id);
    let title = if label_swap.is_some() && lc.title.is_none() {
        fading_content(&head, label_swap, rc, |text| {
            title_row(text.to_string(), String::new(), head_color, subject_color, running && text == head)
        })
    } else {
        div()
            .relative()
            .min_w_0()
            .flex_shrink_1()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(
                title_row(head, subject_text, head_color, subject_color, running)
                    .when(fading, |d| d.opacity(settle)),
            )
            .children(was_title.map(|(old_head, old_subject)| {
                // Fade the old muted wording into its settled replacement.
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .opacity(1. - settle)
                    .child(title_row(
                        old_head,
                        shown_subject(&old_subject),
                        t.text_muted,
                        t.text_muted,
                        false,
                    ))
            }))
            .into_any_element()
    };

    let desc = description.map(|text| {
        let diffstat = matches!(step.body, StepBody::Diff { .. }) && text.starts_with('+');
        let el = div()
            .flex_none()
            .t_small()
            .text_color(c(t.text_muted))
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
    let open_now = fold.open;
    let row_toggle = lc.row_toggle;
    let trigger_title = lc.title.clone().unwrap_or_else(|| step.title());
    let choice = if row_toggle {
        line_id
    } else {
        format!("{line_id}={}", if open_now { 0 } else { 1 })
    };
    let line = div()
        .id(ElementId::Name(format!("trace-{}", lc.line_id).into()))
        .w_full()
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
        .child(div().flex_1())
        .children(desc)
        .children(chevron)
        .when(expandable, |d| {
            disclosure_button(d, trigger_title, choice, open_now, rc)
        });

    let body = (expandable && fold.visible()).then(|| {
        let content = render_body(step, &lc, depth, rc);
        let timing_h = if duration.is_some() {
            crate::style::CAPTION.line + 4.
        } else {
            0.
        };
        let el = div()
            .ml(zpx(15.))
            .pl(zpx(12.))
            .py(zpx(4.))
            .border_l_1()
            .border_color(c(t.border))
            .flex()
            .flex_col()
            .gap(zpx(4.))
            .child(content)
            .children(
                duration.map(|time| div().t_caption().text_color(c(t.text_muted)).child(time)),
            );
        fold_clip(el, &lc.line_id, body_height(step) + timing_h, fold, rc)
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
    let natural = heights
        .borrow()
        .get(&key)
        .copied()
        .map_or(zpx(est), gpui::px);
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
    // Refresh the measurement even at rest after wrapping or streaming changes.
    if fold.settled() && fold.open {
        return div().relative().child(el).child(measure).into_any_element();
    }
    div()
        .overflow_hidden()
        .h(natural * fold.height)
        .opacity(fold.opacity)
        .child(div().relative().flex_none().child(el).child(measure))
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
            let line_id = match lc.lookup_group {
                Some(group_id) => crate::turn::line_id(group_id, &child.id),
                None => format!("{}/{}", lc.line_id, child.id),
            };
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
    let fold = Fold::manual(&raw_id, raw_open, rc);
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
                    .child(value.clone()),
            )
    });
    let toggle = (!b.raw.trim().is_empty()).then(|| {
        let button = div()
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
            .child("Raw");
        disclosure_button(
            button,
            "Raw output".into(),
            format!("{raw_id}={}", usize::from(!raw_open)),
            raw_open,
            rc,
        )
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
                StepStatus::Running => t.text_muted,
                _ => t.text_muted,
            };
            let elapsed = rc.now.saturating_duration_since(rc.clock_epoch);
            let label_elapsed = rc.now.saturating_duration_since(rc.run_at.unwrap_or(rc.clock_epoch));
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
                        .when(step.status == StepStatus::Running, |d| {
                            d.child(activity_dots(c(color), elapsed, rc.reduced))
                        })
                        .when(step.status != StepStatus::Running, |d| {
                            d.child(icon.el(zpx(12.)))
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .type_step(ACTIVITY_TITLE)
                        .text_color(c(text_color))
                        .when(step.status == StepStatus::Done, |d| d.line_through())
                        .child(live_activity_word(
                            &entry.content, label_elapsed, c(text_color), c(t.text),
                            rc.reduced || step.status != StepStatus::Running,
                        )),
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
                let mut parts = Vec::new();
                if count > 1 {
                    parts.push(format!("{count} calls"));
                }
                if failed > 0 {
                    parts.push(format!("{failed} failed"));
                }
                step.description = (!parts.is_empty()).then(|| parts.join(" · "));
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
                let b = next_burst(step.started_ms);
                let command = (step.kind == StepKind::Execute
                    && tool.is_some_and(|t| t.name != "script"))
                .then(|| tool.map(|t| t.detail.clone()).unwrap_or_default());
                let mut lc = LineCtx::new(line_id.clone(), tool.map_or("", |t| t.name.as_str()));
                lc.over = over(&line_id);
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
                parent.children = group.steps;
                let b = next_burst(parent.started_ms);
                let mut lc = LineCtx::new(line_id.clone(), "");
                lc.over = over(&line_id);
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
                parent.children = group.steps;
                let b = next_burst(parent.started_ms);
                let mut lc = LineCtx::new(line_id.clone(), "");
                lc.lookup_group = Some(&group_id);
                lc.over = over(&line_id).or_else(|| {
                    parent
                        .children
                        .iter()
                        .any(|child| {
                            over(&crate::turn::line_id(&group_id, &child.id)) == Some(true)
                        })
                        .then_some(true)
                });
                lc.burst = b;
                lc.title = Some(group.title);
                lines.push(render_line(&parent, lc, 0, rc));
            }
        }
    }
    trace_track(rc.tokens)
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
    trace_track(rc.tokens).child(render_line(&step, lc, 0, rc))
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
    div()
        .w_full()
        .ml(zpx(-INSET))
        .py(zpx(2.))
        .child(render_line(&step, lc, 0, rc))
}

/// A live status outside the transcript row's repaint clock. One animation
/// schedules frames; every dot samples the same shared wave phase.
pub fn live_status_chrome(
    label: &str,
    chevron: Option<f32>,
    t: keel_theme::Tokens,
    reduced: bool,
    dot_epoch: std::time::Instant,
    label_epoch: std::time::Instant,
    animation_id: &'static str,
) -> gpui::Div {
    let ink = c(t.text_muted);
    if reduced {
        return live_status_chrome_with_indicator(
            div().min_w_0().whitespace_nowrap().child(label.to_owned()).into_any_element(),
            chevron,
            t,
            activity_dots(ink, std::time::Duration::ZERO, true),
        );
    }
    let label = label.to_owned();
    div().max_w_full().child(
        div().with_animation(
            animation_id,
            Animation::new(crate::motion::DOT_GRID_PERIOD).repeat(),
            move |d, _| {
                d.child(live_status_chrome_with_indicator(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(live_activity_word(&label, label_epoch.elapsed(), ink, c(t.text), false))
                        .into_any_element(),
                    chevron,
                    t,
                    activity_dots(ink, dot_epoch.elapsed(), false),
                ))
            },
        ),
    )
}

fn live_status_chrome_with_indicator(
    label: gpui::AnyElement,
    chevron: Option<f32>,
    t: keel_theme::Tokens,
    indicator: gpui::AnyElement,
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
        .type_step(ACTIVITY_TITLE)
        .text_color(c(t.text_muted))
        .child(
            div()
                .flex_none()
                .size(zpx(14.))
                .flex()
                .items_center()
                .justify_center()
                .child(indicator),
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

#[derive(Clone, Debug)]
pub(crate) struct ActivityExit {
    label: String,
    at: std::time::Instant,
    anchor: Option<String>,
}

#[derive(Default)]
pub(crate) struct ActivityTail {
    visible: Option<(String, Option<String>)>,
    leaving: Option<ActivityExit>,
}

impl ActivityTail {
    pub(crate) fn update(
        &mut self,
        label: Option<&str>,
        now: std::time::Instant,
        reduced: bool,
        replaced_by_status: bool,
        anchor: Option<&str>,
    ) -> Option<ActivityExit> {
        if let Some(label) = label {
            if self.visible.as_ref().is_none_or(|(old, slot)| old != label || slot.as_deref() != anchor) {
                self.visible = Some((label.to_owned(), anchor.map(str::to_owned)));
            }
            self.leaving = None;
        } else if let Some((label, slot)) = self.visible.take()
            && !reduced && !replaced_by_status && slot.as_deref() == anchor
        {
            self.leaving = Some(ActivityExit { label, at: now, anchor: slot });
        }
        if reduced || replaced_by_status || self.leaving.as_ref().is_some_and(|exit| {
            exit.anchor.as_deref() != anchor
                || now.saturating_duration_since(exit.at) >= crate::motion::ACTIVITY_FADE
        }) {
            self.leaving = None;
        }
        self.leaving.clone()
    }
}

impl ActivityExit {
    /// Paint in the existing tail/viewport instead of putting another row
    /// between the user and answer. Freeze the dots and do not shimmer out.
    pub(crate) fn render(
        &self,
        t: keel_theme::Tokens,
        now: std::time::Instant,
        epoch: std::time::Instant,
        reduced: bool,
        top_padding: f32,
    ) -> Option<gpui::Div> {
        self.paint(t, now, epoch, reduced).map(|body| {
            div().absolute().top(gpui::relative(1.)).left_0().right_0()
                .px_4().pt(zpx(top_padding)).child(body)
        })
    }

    pub(crate) fn paint(
        &self,
        t: keel_theme::Tokens,
        now: std::time::Instant,
        epoch: std::time::Instant,
        reduced: bool,
    ) -> Option<gpui::Div> {
        let p = crate::motion::activity_progress(now.saturating_duration_since(self.at), reduced)?;
        Some(
            div()
                .opacity(0.56 * (1. - p))
                .child(live_status_chrome_with_indicator(
                    div().whitespace_nowrap().child(self.label.clone()).into_any_element(),
                    None,
                    t,
                    activity_dots(c(t.text_muted), self.at.saturating_duration_since(epoch), false),
                )),
        )
    }
}

/// The original 3×3 opacity-only wave, sampled against the shared chat
/// clock so changing a label or moving from waiting to trace never restarts it.
fn activity_dots(
    ink: gpui::Hsla,
    elapsed: std::time::Duration,
    reduced: bool,
) -> AnyElement {
    let phase = (elapsed.as_secs_f64() / crate::motion::DOT_GRID_PERIOD.as_secs_f64()).fract() as f32;
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(zpx(2.))
        .children((0..3).map(|row| {
            div().flex().flex_row().gap(zpx(2.)).children((0..3).map(move |col| {
                let opacity = if reduced {
                    0.6
                } else {
                    crate::motion::dot_grid_opacity(phase, 3 * row + col)
                };
                div().size(zpx(3.)).rounded_full().bg(ink).opacity(opacity)
            }))
        }))
        .into_any_element()
}

const QUIET_LABEL_CYCLE: f64 = 3.60;
const QUIET_LABEL_SWEEP: f64 = 1.99;
const QUIET_LABEL_RATE: f64 = 1.20;

fn quiet_label_phase(elapsed: std::time::Duration, reduced: bool) -> Option<f32> {
    let phase = elapsed.as_secs_f64().rem_euclid(QUIET_LABEL_CYCLE);
    (!reduced && phase < QUIET_LABEL_SWEEP).then(|| (phase / QUIET_LABEL_SWEEP) as f32)
}

fn quiet_label_playback_phase(elapsed: std::time::Duration, reduced: bool) -> Option<f32> {
    // Speed the whole cycle up without shifting its first frame or duty cycle.
    quiet_label_phase(
        elapsed.mul_f64(QUIET_LABEL_RATE) + std::time::Duration::from_millis(280),
        reduced,
    )
}

fn quiet_label_weight(x: f32, advance: f32, phase: f32) -> f32 {
    let d = x - (-34. + (advance + 56.) * phase);
    let wing = if d >= 0. { 34. } else { 22. };
    if d.abs() >= wing {
        0.
    } else {
        0.47 * (0.5 + 0.5 * (std::f32::consts::PI * d / wing).cos())
    }
}

/// Start the first sweep already approaching short waiting labels. Every
/// surface uses the turn epoch, not the last wording change.
pub(crate) fn live_activity_word(
    label: &str,
    elapsed: std::time::Duration,
    base: gpui::Hsla,
    peak: gpui::Hsla,
    reduced: bool,
) -> AnyElement {
    let plain = gpui::StyledText::new(label.to_owned());
    if let Some(phase) = quiet_label_playback_phase(
        elapsed,
        reduced || label.trim().is_empty() || base == peak,
    ) {
        QuietLabel { plain, phase, base, peak }.into_any_element()
    } else {
        plain.into_any_element()
    }
}

/// GPUI includes color changes in its shaping runs, which can change
/// kerning, measured width, and disclosure position. Keep ordinary
/// StyledText in charge of layout and ellipsis, and color the laid-out
/// glyphs at paint time. No second text layer or extra accessible node.
struct QuietLabel {
    plain: gpui::StyledText,
    phase: f32,
    base: gpui::Hsla,
    peak: gpui::Hsla,
}

impl IntoElement for QuietLabel {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for QuietLabel {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        self.plain.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        state: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        self.plain
            .prepaint(id, inspector, bounds, state, window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        state: &mut (),
        prepaint: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        let layout = self.plain.layout();
        let lines = layout.line_layouts();
        // Decoration runs are consumed in glyph order; leave reordered or
        // unusual multi-line text legible using the native plain paint path.
        if let [line] = lines.as_slice()
            && line.wrap_boundaries().is_empty()
            && line
                .runs()
                .iter()
                .flat_map(|r| &r.glyphs)
                .map(|g| g.index)
                .is_sorted()
        {
            let shaped = &line.unwrapped_layout;
            let zoom = crate::style::zoom();
            let advance = f32::from(shaped.width) / zoom;
            let mut colors: Vec<gpui::DecorationRun> = Vec::new();
            for (i, ch) in layout.text().char_indices() {
                let len = ch.len_utf8();
                let x0 = f32::from(shaped.x_for_index(i));
                let x1 = f32::from(shaped.x_for_index(i + len));
                let weight = quiet_label_weight((x0 + x1) / (2. * zoom), advance, self.phase);
                let color = if weight == 0. || ch.is_whitespace() {
                    self.base
                } else {
                    lerp_color(self.base, self.peak, weight)
                };
                if let Some(last) = colors.last_mut()
                    && last.color == color
                {
                    last.len += len as u32;
                } else {
                    colors.push(gpui::DecorationRun {
                        len: len as u32,
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    });
                }
            }
            let _ = shaped.paint(
                bounds.origin,
                layout.line_height(),
                gpui::TextAlign::Left,
                Some(bounds.size.width),
                &colors,
                window,
                cx,
            );
        } else {
            self.plain
                .paint(id, inspector, bounds, state, prepaint, window, cx);
        }
    }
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
    let fold = Fold::manual(item.row_id(), expanded, rc);
    let row_id = item.row_id().to_string();
    let group: gpui::SharedString = format!("worked-{row_id}").into();
    let transition = item
        .activity_paint
        .as_ref()
        .and_then(|m| m.fraction(rc.now, rc.reduced).map(|p| (m, p)));
    if live {
        let elapsed = rc.now.saturating_duration_since(rc.clock_epoch);
        let muted = c(t.text_muted);
        let swapping = rc
            .step_from
            .as_ref()
            .is_some_and(|swap| swap.from != label && swap.running(rc.now));
        let label_elapsed = rc
            .now
            .saturating_duration_since(rc.run_at.unwrap_or(rc.clock_epoch));
        let words = fading_content(label, rc.step_from.as_ref(), rc, |text| {
            div().whitespace_nowrap().child(live_activity_word(
                text,
                label_elapsed,
                muted,
                c(t.text),
                rc.reduced || swapping || text != label,
            ))
        });
        return div()
            .w_full()
            .h(zpx(LINE_H))
            .flex()
            .items_center()
            .child(disclosure_button(
                live_status_chrome_with_indicator(
                    words,
                    Some(fold.chevron),
                    t,
                    activity_dots(muted, elapsed, rc.reduced),
                )
                .opacity(transition.map_or(1., |(_, p)| 0.85 + 0.15 * p))
                .id(ElementId::Name(group.clone()))
                .group(group)
                .w_full()
                .rounded(crate::style::r_sm())
                .hover_fade(c(t.hover), None)
                .active(|s| s.opacity(crate::style::PRESS_OPACITY)),
                label.to_owned(),
                row_id,
                expanded,
                rc,
            ));
    }
    let has_errors = label.contains(" failed");
    let (title, timing) = label
        .rsplit_once(" · ")
        .filter(|(_, tail)| {
            tail.starts_with(|ch: char| ch.is_ascii_digit()) && !tail.ends_with("failed")
        })
        .map_or((label, None), |(title, time)| (title, Some(time)));
    let label_color = if expanded { t.text } else { t.text_muted };
    let settled = transition.and_then(|(motion, p)| match motion {
        crate::transcript::ActivityPaint::Settling { label, at } => Some((label, *at, p)),
        _ => None,
    });
    let mark = div()
        .flex_none()
        .text_color(c(if has_errors { t.danger } else { t.success }))
        .child(if has_errors { Icon::Alert } else { Icon::Check }.el(zpx(12.)))
        .into_any_element();
    div()
        .w_full()
        .h(zpx(LINE_H))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .child(
            disclosure_button(
                div()
                    .id(ElementId::Name(group.clone()))
                    .group(group.clone())
                    .opacity(settled.map_or(1., |(_, _, p)| 0.78 + 0.22 * p))
                    .w_full()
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
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY)),
                label.to_owned(),
                row_id,
                expanded,
                rc,
            )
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
                title,
                label_color,
                &group,
                None,
                rc,
            )))
            .children(timing.map(|time| {
                div()
                    .flex_none()
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(time.to_owned())
            }))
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
        .when_some(settled, |d, (outgoing, at, p)| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(zpx(LINE_H))
                    .overflow_hidden()
                    .opacity((1. - p) * 0.40)
                    .child(live_status_chrome_with_indicator(
                        div()
                            .whitespace_nowrap()
                            .child(outgoing.to_owned())
                            .into_any_element(),
                        None,
                        t,
                        activity_dots(
                            c(t.text_muted),
                            at.saturating_duration_since(rc.clock_epoch),
                            false,
                        ),
                    )),
            )
        })
}

/// Which models use the ordinary, non-interstitial loader.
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

/// The step name, swapping per [`StepSwap`]. Keep the activity title's
/// line box centered in the row. Reduced motion keeps only the crossfade.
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
            .type_step(ACTIVITY_TITLE)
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
    let rest = (LINE_H - ACTIVITY_TITLE.line) / 2.;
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
    use crate::subagent_state::ChildState;
    let child_state = ChildState::parse(state);
    let status = match child_state {
        ChildState::Running => StepStatus::Running,
        ChildState::Waiting => StepStatus::Pending,
        ChildState::Done => StepStatus::Done,
        ChildState::NotStarted | ChildState::Failed => StepStatus::Error,
        ChildState::Stopped | ChildState::Interrupted | ChildState::Unknown => StepStatus::Cancelled,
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
    step.description = if child_state.live() && live.is_some_and(|i| i.stop_requested) {
        Some("stopping".to_owned())
    } else if child_state == ChildState::NotStarted {
        Some(child_state.label().into())
    } else if matches!(child_state, ChildState::Waiting | ChildState::Interrupted | ChildState::Unknown) {
        Some(child_state.label().to_string())
    } else if fresh {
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
    if !fresh && matches!(child_state, ChildState::NotStarted | ChildState::Waiting | ChildState::Interrupted | ChildState::Unknown) {
        lc.title = Some(step.subject.clone());
    }
    let line = render_line(&step, lc, 0, rc);
    let stop = (child_state.live() && live.is_some_and(|i| i.can_stop && !i.stop_requested)).then(|| {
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
    let open = rc.on_action.clone();
    let accessible_id = id.clone();
    div().w_full().ml(zpx(-INSET)).child(
        div()
            .id(ElementId::Name(format!("subagent-{id}").into()))
            .role(gpui::Role::Button)
            .aria_label(format!("Open subagent: {}", live.map_or(summary, |info| info.description.as_str())))
            .focusable().tab_stop(true)
            .focus_visible(move |s| s.bg(c(t.hover)))
            .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                open(RowAction::OpenSubagent { subagent_id: accessible_id.clone() }, cx)
            })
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
    counts: crate::subagent_state::ChildCounts,
    expanded: bool,
    rc: &RowContext,
) -> gpui::Div {
    let t = rc.tokens;
    let row_id = item.row_id().to_string();
    let fold = Fold::manual(&row_id, expanded, rc);
    let running = counts.live();
    let label = counts.label();
    let on_action = rc.on_action.clone();
    let choice = format!("{row_id}={}", if expanded { 0 } else { 1 });
    let ax_action = on_action.clone();
    let ax_choice = choice.clone();
    let group: gpui::SharedString = format!("subs-{row_id}").into();
    let mark = if running {
        activity_dots(
            c(t.text_muted),
            rc.now.saturating_duration_since(rc.clock_epoch),
            rc.reduced,
        )
    } else {
        let (icon, color) = if counts.failed > 0 {
            (Icon::Alert, t.danger)
        } else if counts.not_started > 0 {
            (Icon::Alert, t.warning)
        } else if counts.done != counts.total() {
            (Icon::Stop, t.text_muted)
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
            .into_any_element()
    };
    let label_color = if expanded && !running { t.text } else { t.text_muted };
    let label_elapsed = rc.now.saturating_duration_since(rc.run_at.unwrap_or(rc.clock_epoch));
    div().w_full().h(zpx(LINE_H)).flex().items_center().child(
        div()
            .id(ElementId::Name(group.clone()))
            .role(gpui::Role::Button).aria_label(label.clone()).aria_expanded(expanded)
            .focusable().tab_stop(true)
            .focus_visible(move |s| s.bg(c(t.hover)))
            .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                ax_action(RowAction::ToggleInstant { row_id: ax_choice.clone() }, cx)
            })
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
            .child(div().flex_none().child(mark))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family(crate::style::SANS)
                    .type_step(ACTIVITY_TITLE)
                    .text_color(c(label_color))
                    .child(live_activity_word(
                        &label, label_elapsed, c(label_color), c(t.text), rc.reduced || !running,
                    )),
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
        TranscriptBlock::SubagentGroup { counts, .. } => counts.running > 0,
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
    fn modeling_and_frame_icons_survive_script_grouping() {
        let call = |id: &str, name: &str| ToolEntry {
            tool_id: id.into(),
            name: name.into(),
            state: "done".into(),
            kind: "execute".into(),
            ..ToolEntry::default()
        };
        for (name, other, expected) in [
            (
                "keel-modeling__model_animate",
                "mcp__keel_modeling__model_preview",
                Icon::BuiltinModeling,
            ),
            (
                "keel-design-frames__frame_edit",
                "mcp__keel_design_frames__frame_preview",
                Icon::BuiltinDesignFrames,
            ),
        ] {
            let mut tools = [
                call("a", "script"),
                call("a/script/1", name),
                call("a/script/2", other),
            ];
            assert_eq!(icon_for(&step_of(&tools[1]), name), expected);
            let steps = build_tool_steps(&tools);
            let parent = &steps[0].0;
            assert_eq!(icon_for(parent, "script"), expected);
            assert_eq!(icon_for(&parent.children[1], ""), expected);
            tools[2] = call("a/script/2", "bash");
            assert_eq!(
                icon_for(&build_tool_steps(&tools)[0].0, "script"),
                Icon::Terminal
            );
        }
        assert_eq!(
            icon_for(&step_of(&call("x", "other__model_eval")), ""),
            Icon::Terminal
        );
        assert_eq!(
            icon_for(&step_of(&call("y", "keel-ui__show_model")), ""),
            Icon::BuiltinModeling
        );
    }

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
    fn trace_reversals_retarget_every_channel_without_a_jump() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        for ms in [45, 90, 135] {
            let opening = ToggleStamp::new(1, start, true, None);
            let reverse = start + Duration::from_millis(ms);
            let closing = ToggleStamp::new(2, reverse, false, Some(&opening));
            let again = reverse + Duration::from_millis(30);
            let reopening = ToggleStamp::new(3, again, true, Some(&closing));
            for (before, after, at) in [(opening, closing, reverse), (closing, reopening, again)] {
                let a = before.sample(at);
                let b = after.sample(at);
                assert_eq!(
                    (a.height, a.opacity, a.chevron),
                    (b.height, b.opacity, b.chevron)
                );
                assert_ne!(a.open, b.open);
            }
            assert!(closing.sample(again).height < opening.sample(reverse).height);
            assert_eq!(
                reopening.sample(again + Duration::from_millis(180)),
                Fold::rest(true)
            );
            assert_eq!(
                closing.sample(reverse + Duration::from_millis(120)),
                Fold::rest(false)
            );
        }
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
    fn quiet_label_enters_and_exits_the_glyphs_then_rests() {
        use std::time::Duration;
        let phase = |ms| quiet_label_phase(Duration::from_millis(ms), false);
        assert_eq!(phase(0), Some(0.));
        assert!(phase(1989).is_some());
        assert_eq!(phase(1990), None);
        assert_eq!(phase(3599), None);
        assert_eq!(phase(3600), Some(0.));
        assert_eq!(quiet_label_phase(Duration::from_millis(1000), true), None);
        let advance = 210.;
        assert_eq!(quiet_label_weight(0., advance, 0.), 0.);
        assert_eq!(quiet_label_weight(advance, advance, 1.), 0.);
        let center = -34. + (advance + 56.) * 0.5;
        assert_eq!(quiet_label_weight(center, advance, 0.5), 0.47);
        assert_eq!(quiet_label_weight(center - 22., advance, 0.5), 0.);
        assert_eq!(quiet_label_weight(center + 34., advance, 0.5), 0.);
    }

    #[test]
    fn quiet_label_plays_twenty_percent_faster_without_shifting_the_first_frame() {
        use std::time::Duration;
        let playback = |ms| quiet_label_playback_phase(Duration::from_millis(ms), false);
        let initial = playback(0).unwrap();
        assert_eq!(Some(initial), quiet_label_phase(Duration::from_millis(280), false));
        assert_eq!(playback(500), quiet_label_phase(Duration::from_millis(880), false));
        assert!(playback(1424).is_some());
        assert_eq!(playback(1425), None);
        assert!((playback(3000).unwrap() - initial).abs() < 1e-6);
        assert_eq!(quiet_label_playback_phase(Duration::from_millis(500), true), None);
        // This part of the first sweep still reaches a short "Thinking" label.
        assert!(quiet_label_weight(12., 54., playback(417).unwrap()) > 0.35);
    }

    #[test]
    fn waiting_exit_never_moves_to_the_answer_or_new_tail() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let mut tail = ActivityTail::default();
        assert!(tail.update(Some("Thinking"), now, false, false, Some("prompt")).is_none());
        assert!(tail.update(None, now, false, true, Some("answer")).is_none());
        assert!(tail.update(Some("Thinking"), now, false, false, Some("prompt")).is_none());
        assert!(tail.update(None, now, false, false, Some("prompt")).is_some());
        assert!(tail.update(None, now, false, false, Some("answer")).is_none());
        assert!(tail.update(Some("Thinking"), now, false, false, None).is_none());
        assert!(tail.update(None, now, false, false, None).is_some());
        assert!(tail.update(None, now + Duration::from_millis(140), false, false, None).is_none());
    }

    #[test]
    fn activity_title_matches_prose_size_with_compact_leading() {
        assert_eq!(ACTIVITY_TITLE.size, crate::style::READING.size);
        assert_eq!(LINE_H - ACTIVITY_TITLE.line, 8.);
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
        assert_eq!(parent.description.as_deref(), Some("2 calls · 1 failed"));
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
