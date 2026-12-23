//! Paint the newest graphemes at their final positions. No playback queue.
use super::{ActivityPaint, TranscriptBlock};
use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;

pub(super) const FADE: Duration = Duration::from_millis(260);
pub(super) const CARD_ENTER: Duration = Duration::from_millis(220);
pub(super) const LINE_FADE: Duration = Duration::from_millis(220);
const START_FADE: f32 = 0.86;
const STEP_US: f32 = 10_500.;
const MAX_SPREAD_US: f32 = 88_000.;
const LINE_MAX_SPREAD_US: f32 = 60_000.;
const LIMIT: usize = 96;
const MAX_PRIOR_LINES: usize = 6;
const MAX_ACTIVE_STAMPS: usize = 24;

fn fade_factor(age: Duration) -> Option<f32> {
    if age >= FADE {
        return None;
    }
    let remaining = 1. - age.as_secs_f32() / FADE.as_secs_f32();
    Some(START_FADE * remaining.powf(1.55))
}

fn card_ease(age: Duration, duration: Duration) -> Option<f32> {
    if age >= duration {
        return None;
    }
    let t = (age.as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
    Some(crate::motion::ease_out_strong(t))
}

/// Slight word/clause cadence within a burst so multi-word chunks sweep with
/// natural reading momentum instead of flat typewriter spacing.
fn grapheme_weight(g: &str) -> f32 {
    if g.contains('\n') {
        1.9
    } else if g.chars().all(char::is_whitespace) {
        1.55
    } else if matches!(g, "," | "." | ";" | ":" | "!" | "?" | "—" | "–") {
        1.45
    } else {
        1.0
    }
}

#[derive(Clone, Debug)]
struct InkLine {
    line: usize,
    at: Instant,
    started_at: Instant,
    letters: Arc<[(Range<usize>, Instant)]>,
}

impl InkLine {
    fn active(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) < FADE
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Ink {
    pub(super) at: Instant,
    /// Set once when the row itself is newly inserted; never reset by appended chunks.
    row_at: Option<Instant>,
    line: usize,
    line_started_at: Instant,
    letters: Arc<[(Range<usize>, Instant)]>,
    /// Recently updated earlier lines (e.g. previous list bullets) finishing their fade.
    prior_lines: Arc<[InkLine]>,
}

#[derive(Clone, Copy)]
pub(crate) struct InkSlice<'a> {
    letters: &'a [(Range<usize>, Instant)],
    started_at: Instant,
}

#[derive(Clone, Debug)]
pub(crate) struct CodePaint {
    pub(super) card_at: Instant,
    seen_lines: usize,
    seen_len: usize,
    ended_with_newline: bool,
    lines: Arc<[(usize, Instant)]>,
}

#[derive(Clone, Debug)]
pub(crate) struct TablePaint {
    pub(super) card_at: Instant,
    seen_rows: usize,
    rows: Arc<[(usize, Instant)]>,
}

fn is_mermaid_lang(lang: Option<&str>) -> bool {
    matches!(lang.map(str::trim), Some("mermaid" | "diagram"))
}

fn count_code_lines(content: &str) -> usize {
    content.split('\n').count().max(1)
}

fn tail(block: &TranscriptBlock) -> Option<(usize, &str)> {
    match block {
        TranscriptBlock::Heading { content, .. }
        | TranscriptBlock::Paragraph { content, .. }
        | TranscriptBlock::Quote { content, .. } => Some((0, content)),
        TranscriptBlock::List { items, .. } => {
            items.last().map(|it| (items.len() - 1, it.text.as_str()))
        }
        _ => None,
    }
}

impl Ink {
    pub(super) fn active(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) < FADE
            || self
                .row_at
                .is_some_and(|at| now.saturating_duration_since(at) < CARD_ENTER)
            || self.prior_lines.iter().any(|l| l.active(now))
    }

    pub(super) fn row_settle(&self, now: Instant) -> f32 {
        let Some(at) = self.row_at else { return 1. };
        card_ease(now.saturating_duration_since(at), CARD_ENTER).unwrap_or(1.)
    }

    pub(super) fn slice(&self, now: Instant, line: usize) -> Option<InkSlice<'_>> {
        if self.line == line {
            let live_letters = now.saturating_duration_since(self.at) < FADE;
            let live_settle = now.saturating_duration_since(self.line_started_at) < CARD_ENTER;
            return (live_letters || live_settle).then_some(InkSlice {
                letters: &self.letters,
                started_at: self.line_started_at,
            });
        }
        self.prior_lines.iter().find(|l| l.line == line).and_then(|l| {
            let live_letters = l.active(now);
            let live_settle = now.saturating_duration_since(l.started_at) < CARD_ENTER;
            (live_letters || live_settle).then_some(InkSlice {
                letters: &l.letters,
                started_at: l.started_at,
            })
        })
    }

    #[cfg(test)]
    pub(super) fn highlights(
        &self,
        now: Instant,
        origin: usize,
        len: usize,
    ) -> impl Iterator<Item = (Range<usize>, gpui::HighlightStyle)> + '_ {
        InkSlice {
            letters: &self.letters,
            started_at: self.line_started_at,
        }
        .highlights(now, origin, len)
    }

    #[cfg(test)]
    pub(super) fn fade_for(&self, now: Instant, origin: usize, len: usize) -> Option<f32> {
        InkSlice {
            letters: &self.letters,
            started_at: self.line_started_at,
        }
        .fade_for(now, origin, len)
    }
}

impl<'a> InkSlice<'a> {
    pub(super) fn highlights(
        self,
        now: Instant,
        origin: usize,
        len: usize,
    ) -> impl Iterator<Item = (Range<usize>, gpui::HighlightStyle)> + 'a {
        self.letters.iter().filter_map(move |(range, at)| {
            if range.start < origin || range.end > origin + len {
                return None;
            }
            let fade_out = fade_factor(now.saturating_duration_since(*at))?;
            Some((
                range.start - origin..range.end - origin,
                gpui::HighlightStyle {
                    fade_out: Some(fade_out),
                    ..Default::default()
                },
            ))
        })
    }

    pub(super) fn fade_for(self, now: Instant, origin: usize, len: usize) -> Option<f32> {
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for (_, style) in self.highlights(now, origin, len) {
            if let Some(fade) = style.fade_out {
                sum += fade;
                count += 1;
            }
        }
        (count > 0).then(|| sum / count as f32)
    }

    pub(super) fn alpha_for(self, now: Instant, origin: usize, len: usize) -> Option<f32> {
        self.fade_for(now, origin, len)
            .map(|fade| (1. - fade).clamp(0., 1.))
    }

    /// Leading-edge opacity for block chrome (list bullets, checkboxes, quote bar, warning icon).
    pub(super) fn lead_alpha(self, now: Instant) -> Option<f32> {
        let (_, at) = self.letters.first()?;
        let fade = fade_factor(now.saturating_duration_since(*at))?;
        Some((1. - fade).clamp(0., 1.))
    }

    /// Gentle vertical settle (`0..=1`) for newly started list items.
    pub(super) fn settle(self, now: Instant) -> f32 {
        card_ease(now.saturating_duration_since(self.started_at), CARD_ENTER).unwrap_or(1.)
    }
}

impl CodePaint {
    pub(super) fn active(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.card_at) < CARD_ENTER
            || self
                .lines
                .iter()
                .any(|(_, at)| now.saturating_duration_since(*at) < LINE_FADE)
    }

    pub(super) fn card_progress(&self, now: Instant) -> Option<f32> {
        card_ease(now.saturating_duration_since(self.card_at), CARD_ENTER)
    }

    pub(super) fn line_alphas(&self, now: Instant) -> Option<Arc<[(usize, f32)]>> {
        let active: Vec<(usize, f32)> = self
            .lines
            .iter()
            .filter_map(|&(ix, at)| {
                let p = card_ease(now.saturating_duration_since(at), LINE_FADE)?;
                Some((ix, (0.12 + 0.88 * p).clamp(0., 1.)))
            })
            .collect();
        (!active.is_empty()).then(|| active.into())
    }
}

impl TablePaint {
    pub(super) fn active(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.card_at) < CARD_ENTER
            || self
                .rows
                .iter()
                .any(|(_, at)| now.saturating_duration_since(*at) < LINE_FADE)
    }

    pub(super) fn card_progress(&self, now: Instant) -> Option<f32> {
        card_ease(now.saturating_duration_since(self.card_at), CARD_ENTER)
    }

    pub(super) fn row_progress(&self, now: Instant, ix: usize) -> Option<f32> {
        if let Some((_, at)) = self.rows.iter().find(|(r, _)| *r == ix) {
            return card_ease(now.saturating_duration_since(*at), LINE_FADE);
        }
        // Gentle restrained cascade for the first few rows on initial card appearance.
        let delay = Duration::from_millis((ix.min(6) as u64) * 14);
        let elapsed = now
            .saturating_duration_since(self.card_at)
            .saturating_sub(delay);
        if now.saturating_duration_since(self.card_at) < delay {
            return Some(0.);
        }
        card_ease(elapsed, LINE_FADE)
    }
}

fn stamp_new_indices(
    mut existing: Vec<(usize, Instant)>,
    range: Range<usize>,
    now: Instant,
) -> Arc<[(usize, Instant)]> {
    existing.retain(|(_, at)| now.saturating_duration_since(*at) < LINE_FADE);
    let added = range.len();
    if added > 0 {
        let spread_us = ((added.saturating_sub(1) as f32) * 16_000.).min(LINE_MAX_SPREAD_US);
        for (i, ix) in range.enumerate() {
            let offset = if added > 1 {
                Duration::from_micros(
                    (spread_us * (added - 1 - i) as f32 / (added - 1) as f32).round() as u64,
                )
            } else {
                Duration::ZERO
            };
            let stamp = now - offset;
            if let Some((_, prev)) = existing.iter_mut().find(|(r, _)| *r == ix) {
                *prev = stamp;
            } else {
                existing.push((ix, stamp));
            }
        }
        if existing.len() > MAX_ACTIVE_STAMPS {
            let drop = existing.len() - MAX_ACTIVE_STAMPS;
            existing.drain(..drop);
        }
    }
    existing.into()
}

fn build_line_letters(
    text: &str,
    prior_len: usize,
    anchor_now: Instant,
    prev_tail: Option<Instant>,
) -> Vec<(Range<usize>, Instant)> {
    let fresh: Vec<(Range<usize>, f32)> = text
        .grapheme_indices(true)
        .rev()
        .take(LIMIT)
        .take_while(|(start, _)| *start >= prior_len)
        .map(|(start, g)| (start..start + g.len(), grapheme_weight(g)))
        .collect();
    let new_count = fresh.len();
    let max_spread = prev_tail.map_or(MAX_SPREAD_US, |floor| {
        MAX_SPREAD_US.min(anchor_now.saturating_duration_since(floor).as_micros() as f32)
    });
    let spread_us = (new_count.saturating_sub(1) as f32 * STEP_US).min(max_spread);
    let total_weight: f32 = fresh.iter().skip(1).map(|(_, w)| *w).sum();
    let mut cum_weight = 0.0f32;
    fresh
        .into_iter()
        .map(|(range, w)| {
            let head_start = if new_count > 1 && total_weight > 0. {
                let frac = cum_weight / total_weight;
                cum_weight += w;
                Duration::from_micros((spread_us * frac).round() as u64)
            } else {
                Duration::ZERO
            };
            (range, anchor_now - head_start)
        })
        .collect()
}

fn paint_list(
    items: &[crate::markdown::ListItem],
    old: Option<&super::TranscriptRowItem>,
    now: Instant,
) -> Option<ActivityPaint> {
    if items.is_empty() {
        return old.and_then(|row| row.activity_paint.clone());
    }
    let old_items = old.and_then(|row| match &row.block {
        TranscriptBlock::List { items, .. } => Some(items.as_slice()),
        _ => None,
    });
    let old_ink = old.and_then(|row| match &row.activity_paint {
        Some(ActivityPaint::Ink(ink)) => Some(ink),
        _ => None,
    });
    let row_at = match old {
        None => Some(now),
        Some(_) => old_ink.and_then(|ink| ink.row_at),
    };
    let last_ix = items.len() - 1;
    let old_len = old_items.map_or(0, |v| v.len());

    // Keep unchanged still-fading earlier lines alive.
    let mut prior_lines: Vec<InkLine> = Vec::new();
    if let Some(ink) = old_ink {
        for pl in ink.prior_lines.iter() {
            if pl.line < last_ix && pl.active(now) {
                prior_lines.push(pl.clone());
            }
        }
        if ink.line < last_ix && ink.active(now) {
            prior_lines.push(InkLine {
                line: ink.line,
                at: ink.at,
                started_at: ink.line_started_at,
                letters: ink.letters.clone(),
            });
        }
    }

    // If multiple items arrived in one burst (or the whole list was inserted at once),
    // cascade all newly added items up to MAX_PRIOR_LINES + 1 instead of popping earlier ones.
    let start_new = if old_len == 0 {
        items.len().saturating_sub(MAX_PRIOR_LINES + 1)
    } else if items.len() > old_len {
        old_len.saturating_sub(1).max(items.len().saturating_sub(MAX_PRIOR_LINES + 1))
    } else {
        last_ix
    };

    let mut last_letters = Vec::new();
    let mut last_started_at = now;
    let added_span = last_ix.saturating_sub(start_new);
    let cascade_step_us = if added_span > 0 {
        (22_000.0f32).min(MAX_SPREAD_US / added_span as f32)
    } else {
        0.
    };

    for ix in start_new..=last_ix {
        let text = items[ix].text.as_str();
        let prior = old_items
            .and_then(|v| v.get(ix))
            .map_or("", |it| it.text.as_str());
        if ix < last_ix && text == prior {
            continue;
        }
        if !text.starts_with(prior) {
            if ix == last_ix {
                return None;
            }
            continue;
        }
        if text == prior && ix == last_ix {
            return old.and_then(|row| row.activity_paint.clone());
        }
        let anchor = if added_span > 0 && old_len != items.len() {
            now - Duration::from_micros(((last_ix - ix) as f32 * cascade_step_us).round() as u64)
        } else {
            now
        };
        let prev_tail = old_ink.and_then(|ink| {
            if ink.line == ix && ink.active(now) {
                ink.letters.last().map(|(_, at)| *at)
            } else {
                None
            }
        });
        let mut letters = build_line_letters(text, prior.len(), anchor, prev_tail);
        let boundary = letters.last().map_or(text.len(), |(r, _)| r.start);
        if let Some(ink) = old_ink
            && ink.line == ix
            && ink.active(now)
        {
            letters.extend(
                ink.letters
                    .iter()
                    .rev()
                    .filter(|(r, at)| {
                        r.end <= boundary
                            && now.saturating_duration_since(*at) < FADE
                            && (r.end < prior.len() || boundary == prior.len())
                    })
                    .take(LIMIT - letters.len())
                    .cloned(),
            );
        }
        letters.reverse();
        let started_at = match old_ink {
            Some(ink) if ink.line == ix && text.starts_with(prior) && !prior.is_empty() => {
                ink.line_started_at
            }
            _ => anchor,
        };
        if ix < last_ix {
            if !letters.is_empty() {
                prior_lines.retain(|pl| pl.line != ix);
                prior_lines.push(InkLine {
                    line: ix,
                    at: anchor,
                    started_at,
                    letters: letters.into(),
                });
            }
        } else {
            last_letters = letters;
            last_started_at = started_at;
        }
    }

    if prior_lines.len() > MAX_PRIOR_LINES {
        let drop = prior_lines.len() - MAX_PRIOR_LINES;
        prior_lines.drain(..drop);
    }
    (!last_letters.is_empty() || !prior_lines.is_empty()).then(|| {
        ActivityPaint::Ink(Ink {
            at: now,
            row_at,
            line: last_ix,
            line_started_at: last_started_at,
            letters: last_letters.into(),
            prior_lines: prior_lines.into(),
        })
    })
}

pub(super) fn paint(
    block: &TranscriptBlock,
    old: Option<&super::TranscriptRowItem>,
    now: Instant,
) -> Option<ActivityPaint> {
    match block {
        TranscriptBlock::List { items, .. } => return paint_list(items, old, now),
        TranscriptBlock::Code {
            language,
            content,
            closed,
            ..
        } => {
            if let Some(prev_row) = old {
                if let TranscriptBlock::Code {
                    language: old_lang,
                    content: old_content,
                    closed: old_closed,
                    ..
                } = &prev_row.block
                {
                    if is_mermaid_lang(old_lang.as_deref())
                        && !*old_closed
                        && is_mermaid_lang(language.as_deref())
                        && *closed
                    {
                        return Some(ActivityPaint::Card(now));
                    }
                    if let Some(ActivityPaint::Code(prev)) = &prev_row.activity_paint {
                        let new_lines = count_code_lines(content);
                        let mut lines = prev.lines.to_vec();
                        if !*closed && !is_mermaid_lang(language.as_deref()) && content.starts_with(old_content) && content.len() > prev.seen_len {
                            let start = if prev.ended_with_newline {
                                prev.seen_lines.saturating_sub(1)
                            } else {
                                prev.seen_lines
                            };
                            let range = start.min(new_lines)..new_lines;
                            lines = stamp_new_indices(lines, range, now).to_vec();
                        } else {
                            lines.retain(|(_, at)| now.saturating_duration_since(*at) < LINE_FADE);
                        }
                        return Some(ActivityPaint::Code(CodePaint {
                            card_at: prev.card_at,
                            seen_lines: new_lines,
                            seen_len: content.len(),
                            ended_with_newline: content.ends_with('\n'),
                            lines: lines.into(),
                        }));
                    }
                }
                return prev_row.activity_paint.clone();
            }
            return Some(ActivityPaint::Code(CodePaint {
                card_at: now,
                seen_lines: count_code_lines(content),
                seen_len: content.len(),
                ended_with_newline: content.ends_with('\n'),
                lines: Arc::from([]),
            }));
        }
        TranscriptBlock::Table { rows, .. } => {
            if let Some(prev_row) = old {
                if let Some(ActivityPaint::Table(prev)) = &prev_row.activity_paint {
                    let row_list = if rows.len() > prev.seen_rows {
                        stamp_new_indices(prev.rows.to_vec(), prev.seen_rows..rows.len(), now)
                    } else {
                        let mut kept = prev.rows.to_vec();
                        kept.retain(|(_, at)| now.saturating_duration_since(*at) < LINE_FADE);
                        kept.into()
                    };
                    return Some(ActivityPaint::Table(TablePaint {
                        card_at: prev.card_at,
                        seen_rows: rows.len(),
                        rows: row_list,
                    }));
                }
                return prev_row.activity_paint.clone();
            }
            return Some(ActivityPaint::Table(TablePaint {
                card_at: now,
                seen_rows: rows.len(),
                rows: Arc::from([]),
            }));
        }
        _ => {}
    }

    let Some((line, text)) = tail(block) else {
        return old.map_or_else(
            || Some(ActivityPaint::Card(now)),
            |row| row.activity_paint.clone(),
        );
    };
    let previous = old.and_then(|row| tail(&row.block));
    let prior = match previous {
        Some((i, s)) if i == line => s,
        _ => "",
    };
    if prior == text {
        return old.and_then(|row| row.activity_paint.clone());
    }
    // A markdown reinterpretation can replace an entire run. Never flash it.
    if !text.starts_with(prior) {
        return None;
    }
    let old_ink = old.and_then(|row| match &row.activity_paint {
        Some(ActivityPaint::Ink(ink)) => Some(ink),
        _ => None,
    });
    let row_at = match old {
        None => Some(now),
        Some(_) => old_ink.and_then(|ink| ink.row_at),
    };
    let line_started_at = match old_ink {
        Some(ink) if ink.line == line => ink.line_started_at,
        _ => now,
    };
    let prev_tail = old_ink.and_then(|ink| {
        if ink.line == line && ink.active(now) {
            ink.letters.last().map(|(_, at)| *at)
        } else {
            ink.letters
                .last()
                .map(|(_, at)| *at)
                .filter(|_| ink.active(now))
        }
    });
    let fresh: Vec<(Range<usize>, f32)> = text
        .grapheme_indices(true)
        .rev()
        .take(LIMIT)
        .take_while(|(start, _)| *start >= prior.len())
        .map(|(start, g)| (start..start + g.len(), grapheme_weight(g)))
        .collect();
    let new_count = fresh.len();
    let max_spread = prev_tail.map_or(MAX_SPREAD_US, |floor| {
        MAX_SPREAD_US.min(now.saturating_duration_since(floor).as_micros() as f32)
    });
    let spread_us = (new_count.saturating_sub(1) as f32 * STEP_US).min(max_spread);
    let total_weight: f32 = fresh
        .iter()
        .skip(1)
        .map(|(_, w)| *w)
        .sum();
    let mut cum_weight = 0.0f32;
    let mut letters: Vec<(Range<usize>, Instant)> = fresh
        .into_iter()
        .map(|(range, w)| {
            let head_start = if new_count > 1 && total_weight > 0. {
                let frac = cum_weight / total_weight;
                cum_weight += w;
                Duration::from_micros((spread_us * frac).round() as u64)
            } else {
                Duration::ZERO
            };
            (range, now - head_start)
        })
        .collect();
    let boundary = letters.last().map_or(text.len(), |(r, _)| r.start);
    let mut prior_lines: Vec<InkLine> = Vec::new();
    if let Some(ink) = old_ink {
        // Carry forward still-fading earlier lines (e.g. previous list bullets).
        for pl in ink.prior_lines.iter() {
            if pl.line != line && pl.active(now) {
                prior_lines.push(pl.clone());
            }
        }
        if ink.line == line && ink.active(now) {
            // The previous final cluster can absorb a combining mark or joiner.
            letters.extend(
                ink.letters
                    .iter()
                    .rev()
                    .filter(|(r, at)| {
                        r.end <= boundary
                            && now.saturating_duration_since(*at) < FADE
                            && (r.end < prior.len() || boundary == prior.len())
                    })
                    .take(LIMIT - letters.len())
                    .cloned(),
            );
        } else if ink.line != line && ink.active(now) {
            prior_lines.push(InkLine {
                line: ink.line,
                at: ink.at,
                started_at: ink.line_started_at,
                letters: ink.letters.clone(),
            });
        }
    }
    if prior_lines.len() > MAX_PRIOR_LINES {
        let drop = prior_lines.len() - MAX_PRIOR_LINES;
        prior_lines.drain(..drop);
    }
    letters.reverse();
    (!letters.is_empty()).then(|| {
        ActivityPaint::Ink(Ink {
            at: now,
            row_at,
            line,
            line_started_at,
            letters: letters.into(),
            prior_lines: prior_lines.into(),
        })
    })
}

impl super::TranscriptRowItem {
    pub(super) fn ink(&self, rc: &super::RowContext, line: usize) -> Option<InkSlice<'_>> {
        match &self.activity_paint {
            Some(ActivityPaint::Ink(ink)) if !rc.reduced => ink.slice(rc.now, line),
            _ => None,
        }
    }

    pub(super) fn card_progress(&self, now: Instant, reduced: bool) -> Option<f32> {
        if reduced {
            return None;
        }
        match &self.activity_paint {
            Some(ActivityPaint::Card(at)) => {
                card_ease(now.saturating_duration_since(*at), CARD_ENTER)
            }
            Some(ActivityPaint::Code(code)) => code.card_progress(now),
            Some(ActivityPaint::Table(table)) => table.card_progress(now),
            _ => None,
        }
    }

    pub(super) fn code_line_alphas(
        &self,
        now: Instant,
        reduced: bool,
    ) -> Option<Arc<[(usize, f32)]>> {
        if reduced {
            return None;
        }
        match &self.activity_paint {
            Some(ActivityPaint::Code(code)) => code.line_alphas(now),
            _ => None,
        }
    }

    pub(super) fn table_row_progress(&self, now: Instant, reduced: bool, ix: usize) -> Option<f32> {
        if reduced {
            return None;
        }
        match &self.activity_paint {
            Some(ActivityPaint::Table(table)) => table.row_progress(now, ix),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{TranscriptRowItem, TranscriptState};

    fn para(text: &str) -> TranscriptBlock {
        TranscriptBlock::Paragraph {
            id: "m#0".into(),
            content: text.into(),
            spans: vec![],
        }
    }

    #[test]
    fn regular_stream_keeps_graphemes_whole_and_preserves_prior_times() {
        let now = Instant::now();
        let mut row = TranscriptRowItem::new("m", "assistant", para("a👩🏽‍💻"));
        row.activity_paint = paint(&row.block, None, now);
        let Some(ActivityPaint::Ink(first)) = &row.activity_paint else {
            panic!()
        };
        assert_eq!(first.letters.len(), 2);
        let later = now + Duration::from_millis(40);
        let Some(ActivityPaint::Ink(next)) = paint(&para("a👩🏽‍💻e\u{301}"), Some(&row), later)
        else {
            panic!()
        };
        assert_eq!(&next.letters[..2], &first.letters[..]);
        assert_eq!(next.letters[2].0.len(), 3);
        assert_eq!(next.highlights(now + FADE, 0, 100).count(), 1);
        assert_eq!(next.highlights(later + FADE, 0, 100).count(), 0);
        assert!(paint(&para("rewritten"), Some(&row), later).is_none());
    }

    #[test]
    fn regular_stream_never_splits_an_extended_cluster_or_queues_a_burst() {
        let now = Instant::now();
        let mut row = TranscriptRowItem::new("m", "assistant", para("e"));
        row.activity_paint = paint(&row.block, None, now);
        assert!(paint(&para("e\u{301}"), Some(&row), now).is_none());
        let Some(ActivityPaint::Ink(ink)) = paint(&para(&"x".repeat(500)), None, now) else {
            panic!()
        };
        assert_eq!(ink.letters.len(), LIMIT);
        assert!(ink.letters.iter().all(|(_, at)| *at <= now));
    }

    #[test]
    fn regular_stream_multi_word_burst_sweeps_smoothly_without_plateau() {
        let now = Instant::now();
        let text = "This arrives in one smooth multi-word burst";
        let Some(ActivityPaint::Ink(ink)) = paint(&para(text), None, now) else {
            panic!()
        };
        assert_eq!(ink.letters.len(), text.graphemes(true).count());
        assert!(ink.letters.iter().all(|(_, at)| *at <= now));
        for pair in ink.letters.windows(2) {
            assert!(
                pair[0].1 < pair[1].1,
                "expected strict left-to-right sweep, got {:?} >= {:?}",
                pair[0].1,
                pair[1].1
            );
        }
        let fade_at = |ms: u64, idx: usize| {
            let (range, _) = &ink.letters[idx];
            ink.highlights(now + Duration::from_millis(ms), range.start, range.len())
                .next()
                .and_then(|(_, s)| s.fade_out)
                .unwrap_or(0.)
        };
        let last = ink.letters.len() - 1;
        assert!(fade_at(0, 0) >= 0.40, "leading word should still fade visibly");
        assert!(fade_at(0, last) >= 0.80, "newest letter should start clearly dimmed");
        assert!(fade_at(0, last) > fade_at(60, last));
        assert!(fade_at(60, last) > fade_at(140, last));
        assert!(fade_at(140, last) > fade_at(200, last));
        assert_eq!(fade_at(260, last), 0.);
        assert!(ink.fade_for(now, 0, 4).is_some_and(|f| f >= 0.40));
        assert_eq!(ink.fade_for(now + FADE, 0, 4), None);

        // A follow-up burst arriving 35ms later continues monotonically from the
        // prior chunk's tail instead of flashing brighter than the previous letter.
        let mut row = TranscriptRowItem::new("m", "assistant", para(text));
        let prev_end = ink.letters.last().unwrap().1;
        row.activity_paint = Some(ActivityPaint::Ink(ink));
        let next_at = now + Duration::from_millis(35);
        let extended = format!("{text} and continues cleanly");
        let Some(ActivityPaint::Ink(next_ink)) = paint(&para(&extended), Some(&row), next_at)
        else {
            panic!()
        };
        let added = &next_ink.letters[text.graphemes(true).count()..];
        assert!(added[0].1 >= prev_end);
        assert_eq!(added.last().unwrap().1, next_at);
        for pair in added.windows(2) {
            assert!(pair[0].1 <= pair[1].1);
        }
    }

    #[test]
    fn regular_stream_preserves_prior_list_bullet_fade_when_next_bullet_starts() {
        let now = Instant::now();
        let list = |items: &[&str]| TranscriptBlock::List {
            id: "m#list".into(),
            items: items
                .iter()
                .map(|t| crate::markdown::ListItem {
                    depth: 0,
                    marker: "-".into(),
                    task: None,
                    text: (*t).into(),
                    spans: vec![],
                })
                .collect(),
        };
        let mut row = TranscriptRowItem::new("m", "assistant", list(&["First bullet"]));
        row.activity_paint = paint(&row.block, None, now);
        let later = now + Duration::from_millis(60);
        let next = paint(&list(&["First bullet", "Second bullet"]), Some(&row), later);
        let Some(ActivityPaint::Ink(ink)) = next else {
            panic!()
        };
        assert!(ink.slice(later, 0).and_then(|s| s.lead_alpha(later)).is_some());
        assert!(ink.slice(later, 1).and_then(|s| s.lead_alpha(later)).is_some());
        assert!(ink.slice(later + FADE, 0).is_none());

        // Inserting a multi-item list in one burst animates every visible item instead of popping earlier ones.
        let burst = paint(&list(&["One", "Two", "Three"]), None, now);
        let Some(ActivityPaint::Ink(burst_ink)) = burst else {
            panic!()
        };
        assert!(burst_ink.slice(now, 0).and_then(|s| s.lead_alpha(now)).is_some());
        assert!(burst_ink.slice(now, 1).and_then(|s| s.lead_alpha(now)).is_some());
        assert!(burst_ink.slice(now, 2).and_then(|s| s.lead_alpha(now)).is_some());
    }

    #[test]
    fn regular_stream_code_lines_and_table_rows_keep_shell_stable() {
        let now = Instant::now();
        let code = |text: &str, closed: bool, lang: Option<&str>| TranscriptBlock::Code {
            id: "m#code".into(),
            language: lang.map(Into::into),
            content: text.into(),
            line_count: count_code_lines(text),
            spans: vec![],
            closed,
            run: None,
        };
        let mut row = TranscriptRowItem::new("m", "assistant", code("let a = 1;\n", false, Some("rust")));
        row.activity_paint = paint(&row.block, None, now);
        let Some(ActivityPaint::Code(first)) = &row.activity_paint else {
            panic!()
        };
        let shell_at = first.card_at;
        let later = now + Duration::from_millis(300);
        let next = code("let a = 1;\nlet b = 2;\n", false, Some("rust"));
        row.activity_paint = paint(&next, Some(&row), later);
        let Some(ActivityPaint::Code(second)) = &row.activity_paint else {
            panic!()
        };
        assert_eq!(second.card_at, shell_at);
        let alphas = second.line_alphas(later).expect("new code line should fade in");
        assert!(alphas.iter().any(|(ix, a)| *ix == 1 && *a < 0.5));
        assert!(second.line_alphas(later + LINE_FADE).is_none());

        // Closing a mermaid fence triggers a fresh Card reveal for the rendered diagram.
        let mut mrow = TranscriptRowItem::new("m", "assistant", code("graph TD\nA-->B", false, Some("mermaid")));
        mrow.activity_paint = paint(&mrow.block, None, now);
        let settled = paint(&code("graph TD\nA-->B", true, Some("mermaid")), Some(&mrow), later);
        assert!(matches!(settled, Some(ActivityPaint::Card(at)) if at == later));

        // Tables keep card_at stable and animate newly appended rows.
        let table = |n: usize| TranscriptBlock::Table {
            id: "m#tbl".into(),
            align: vec![],
            header: vec![],
            rows: (0..n).map(|_| vec![]).collect(),
        };
        let mut trow = TranscriptRowItem::new("m", "assistant", table(1));
        trow.activity_paint = paint(&trow.block, None, now);
        let Some(ActivityPaint::Table(t1)) = &trow.activity_paint else { panic!() };
        let t_card = t1.card_at;
        trow.activity_paint = paint(&table(2), Some(&trow), later);
        let Some(ActivityPaint::Table(t2)) = &trow.activity_paint else { panic!() };
        assert_eq!(t2.card_at, t_card);
        assert!(t2.row_progress(later, 1).is_some_and(|p| p < 0.1));
        assert!(t2.row_progress(later + LINE_FADE, 1).is_none());
    }

    #[test]
    fn regular_stream_cards_take_final_space_once_and_respect_reduced_motion() {
        for reduced in [false, true] {
            let mut t = TranscriptState::new(reduced);
            t.animate_new = true;
            t.opened_at = Instant::now() - Duration::from_secs(1);
            let card = |v| TranscriptBlock::Rich {
                id: "m#card".into(),
                spec: Arc::new(serde_json::json!({"value":v})),
            };
            t.upsert_message_before_with_reply_motion("m", "assistant", vec![card(1)], &[], true);
            assert!(t.items[0].enter.is_none());
            assert_eq!(t.items[0].activity_paint.is_none(), reduced);
            if !reduced {
                let at = t.items[0].activity_paint.as_ref().unwrap().at();
                assert_eq!(t.items[0].reply_opacity(at, false), 0.0);
                assert!(t.items[0].reply_opacity(at + Duration::from_millis(16), false) > 0.25);
                assert!(t.items[0].reply_opacity(at + Duration::from_millis(50), false) > 0.65);
                assert_eq!(
                    t.items[0].reply_opacity(at + CARD_ENTER, false),
                    1.
                );
                t.upsert_message_before_with_reply_motion(
                    "m",
                    "assistant",
                    vec![card(2)],
                    &[],
                    true,
                );
                assert_eq!(t.items[0].activity_paint.as_ref().unwrap().at(), at);
            }
        }
    }
}
