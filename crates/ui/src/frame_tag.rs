//! The native chat affordance for a frame reference from a trusted engine UI part.
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use keel_proto::design_frames::FrameRef;
use serde_json::Value;

pub(crate) const CHIP_HEIGHT: f32 = 24.;
pub(crate) const CHIP_GAP: f32 = 5.;
pub(crate) const CHIP_MAX_WIDTH: f32 = 184.;
pub(crate) const STRIP_PAD_V: f32 = 4.;

/// Immutable, validated coordinates make equality safe for transcript diffs.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameTag(FrameRef);

impl Eq for FrameTag {}

impl FrameTag {
    pub(crate) fn from_spec(spec: &Value) -> Option<Self> {
        if spec.get("component")?.as_str()? != "design_frame" {
            return None;
        }
        let frame: FrameRef = serde_json::from_value(spec.get("frame")?.clone()).ok()?;
        if frame.id >= i64::MAX as u64
            || (frame.id == 0 && frame.board_chat_id.is_some())
            || !frame.layer_id.is_none_or(|layer| layer > 0 && layer < i64::MAX as u64)
            || !frame.width.is_none_or(|w| w.is_finite() && w > 0.)
            || !frame.height.is_none_or(|h| h.is_finite() && h > 0.)
            || frame.name.trim().is_empty()
            || frame.name.len() > 512
            || ![frame.x, frame.y]
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 1e8)
        {
            return None;
        }
        Some(Self(frame))
    }

    pub(crate) fn reference(&self) -> &FrameRef {
        &self.0
    }

    pub(crate) fn subtitle(&self) -> Option<String> {
        self.0
            .is_nested()
            .then(|| self.0.frame_name.as_deref())
            .flatten()
            .map(|name| {
                name.chars()
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .filter(|name| !name.is_empty())
    }

    pub(crate) fn title(&self) -> String {
        self.0
            .name
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect::<String>()
            .trim()
            .to_string()
    }

    pub(crate) fn coordinates(&self) -> String {
        let short = |n: f32| {
            let rounded = (f64::from(n) * 10.).round() / 10.;
            let s = format!("{:.1}", if rounded == 0. { 0. } else { rounded });
            s.strip_suffix(".0").unwrap_or(&s).to_string()
        };
        let coords = format!("X {} · Y {}", short(self.0.x), short(self.0.y));
        match self.subtitle() {
            Some(parent) => format!("in {parent} · {coords}"),
            None => coords,
        }
    }

    pub(crate) fn chip_width_limit(column_w: f32) -> f32 {
        column_w.clamp(1., CHIP_MAX_WIDTH)
    }

    /// A repeated reference on the same board refreshes its first slot.
    /// Legacy coordinate-only references don't share a trustworthy ID.
    pub(crate) fn push_into(self, tags: &mut Vec<Self>) {
        if self.0.id != 0
            && let Some(existing) = tags.iter_mut().find(|tag| {
                tag.0.id == self.0.id
                    && tag.0.layer_id == self.0.layer_id
                    && tag.0.board_chat_id == self.0.board_chat_id
            })
        {
            *existing = self;
        } else {
            tags.push(self);
        }
    }
}

/// Associate exact displayed frame names with trusted tags from a settled
/// assistant message. The caller owns Markdown/token exclusions and must not
/// pass user text or a streaming message. Returns sorted UTF-8 byte ranges and
/// indices into `tags`; untranslated, ambiguous names remain ordinary text.
pub(crate) fn find_plain_frame_tags(
    text: &str,
    tags: &[FrameTag],
    excluded: &[Range<usize>],
) -> Vec<(Range<usize>, usize)> {
    let mut stable_ids = HashSet::new();
    let mut labels = HashMap::new();
    for (index, tag) in tags.iter().enumerate().rev() {
        let frame = tag.reference();
        if frame.id != 0
            && !stable_ids.insert((frame.board_chat_id.as_deref(), frame.id, frame.layer_id))
        {
            continue;
        }
        // Different targets with the same spelling are not disambiguated
        // by position, by order of the tool calls, or by nearby prose.
        labels
            .entry(tag.title())
            .and_modify(|value| *value = None)
            .or_insert(Some(index));
    }

    let mut candidates = Vec::new();
    for (label, index) in labels {
        let Some(first) = label.chars().next() else {
            continue;
        };
        let mut from = 0;
        while let Some(relative) = text[from..].find(&label) {
            let start = from + relative;
            let end = start + label.len();
            // Advance a character, not the label length: another occurrence
            // may overlap this one and still be usable when this one isn't.
            from = start + first.len_utf8();
            if text[..start].chars().next_back().is_none_or(name_separator)
                && text[end..].chars().next().is_none_or(name_separator)
                && !excluded
                    .iter()
                    .any(|r| r.start < r.end && r.start < end && start < r.end)
            {
                candidates.push((start..end, index));
            }
        }
    }

    // A more specific name wins over an overlapping shorter one, even if
    // the shorter one starts earlier. A tied length prefers the first match.
    // Claim ambiguous spans too, so "Checkout" can't steal "Mobile Checkout"
    // where that full label belongs to two different frames.
    candidates.sort_unstable_by_key(|(range, _)| (Reverse(range.len()), range.start));
    let mut claimed = BTreeMap::new();
    for (range, index) in candidates {
        if claimed
            .range(..range.end)
            .next_back()
            .is_some_and(|(_, (end, _))| *end > range.start)
        {
            continue;
        }
        claimed.insert(range.start, (range.end, index));
    }
    claimed
        .into_iter()
        .filter_map(|(start, (end, index))| index.map(|index| (start..end, index)))
        .collect()
}

// Require a real separator, not just a nonletter. This leaves combining
// marks, variation selectors, and emoji joiners attached to their neighbors
// and errs toward the fallback chip for an unfamiliar separator.
fn name_separator(ch: char) -> bool {
    ch.is_whitespace()
        || (ch.is_ascii_punctuation() && ch != '_')
        || matches!(
            ch,
            '¡' | '«' | '·' | '»' | '¿' | '،' | '؛' | '؟' | '।' | '॥'
                | '\u{2010}'..='\u{2027}'
                | '\u{3001}'..='\u{3003}'
                | '\u{3008}'..='\u{3011}'
                | '\u{3014}'..='\u{301f}'
                | '\u{ff01}'..='\u{ff0f}'
                | '\u{ff1a}'..='\u{ff20}'
                | '\u{ff3b}'..='\u{ff3e}'
                | '\u{ff5b}'..='\u{ff65}'
        )
}

/// Only an upfront estimate. The transcript list measures the actual laid-out
/// wrapping row, including the font and locale of each frame name.
pub(crate) fn estimated_strip_height(tags: &[FrameTag], column_w: f32) -> f32 {
    let max_chip = FrameTag::chip_width_limit(column_w);
    let mut lines = 0;
    let mut used = 0.;
    for tag in tags {
        let text: f32 = tag
            .title()
            .chars()
            .map(|c| if c.is_ascii() { 7. } else { 13. })
            .sum();
        let width = (text + 33.).min(max_chip);
        if used == 0. || used + CHIP_GAP + width > column_w {
            lines += 1;
            used = width;
        } else {
            used += CHIP_GAP + width;
        }
    }
    if lines == 0 {
        return 0.;
    }
    STRIP_PAD_V + CHIP_HEIGHT * lines as f32 + CHIP_GAP * (lines - 1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tag(id: u64, name: &str) -> FrameTag {
        FrameTag::from_spec(&json!({
            "component": "design_frame",
            "frame": { "id": id, "name": name, "x": 0, "y": 0 }
        }))
        .unwrap()
    }

    fn linked<'a>(
        text: &'a str,
        tags: &[FrameTag],
        excluded: &[Range<usize>],
    ) -> Vec<(&'a str, usize)> {
        find_plain_frame_tags(text, tags, excluded)
            .into_iter()
            .map(|(range, index)| (&text[range], index))
            .collect()
    }

    #[test]
    fn exact_case_and_unicode_boundaries_protect_other_words() {
        let tags = [tag(4, "Café"), tag(7, "首頁"), tag(8, "⚙"), tag(9, "Cafe")];
        let text = "«Café», café, Xcafé, XCafé, Cafés, _Café, Café_ —「首頁」。產品首頁　⚙ ⚙️ Cafe\u{0301}.";
        assert_eq!(
            linked(text, &tags, &[]),
            [("Café", 0), ("首頁", 1), ("⚙", 2)]
        );
        let links = find_plain_frame_tags(text, &tags, &[]);
        assert_eq!(links[0].0, "«".len().."«Café".len());
    }

    #[test]
    fn longer_overlapping_names_win_and_matches_remain_in_text_order() {
        let tags = [
            tag(2, "Mobile"),
            tag(3, "New Mobile"),
            tag(4, "Mobile Checkout"),
            tag(5, "Mobile Checkout Deluxe"),
        ];
        assert_eq!(
            linked(
                "New Mobile Checkout Deluxe / Mobile Checkout, Mobile.",
                &tags,
                &[]
            ),
            [
                ("Mobile Checkout Deluxe", 3),
                ("Mobile Checkout", 2),
                ("Mobile", 0)
            ]
        );
    }

    #[test]
    fn ambiguity_is_not_reassigned_to_a_shorter_frame_label() {
        let tags = [
            tag(1, "Checkout"),
            tag(2, "Mobile Checkout"),
            tag(3, "Mobile Checkout"),
            tag(0, "Legacy"),
            tag(0, "Legacy"),
        ];
        assert_eq!(
            linked("Mobile Checkout, Checkout, Legacy.", &tags, &[]),
            [("Checkout", 0)]
        );
    }

    #[test]
    fn repeated_stable_target_uses_its_latest_name() {
        let tags = [tag(5, "Home"), tag(5, "Page"), tag(5, "Page")];
        assert_eq!(
            linked("Home, then Page; Page.", &tags, &[]),
            [("Page", 2), ("Page", 2)]
        );
    }

    #[test]
    fn excludes_crossing_ranges_and_does_not_infer_targets_from_text() {
        let tags = [tag(5, "Café"), tag(6, "Café Menu")];
        let text = "Café (Café Menu), Café. frame:43 Unknown.";
        let menu = text.find("Menu").unwrap();
        // A byte inside é excludes the whole first match without slicing
        // the exclusion range or relying on it to be valid UTF-8.
        assert_eq!(
            linked(text, &tags, &[4..5, menu..menu + 4]),
            [("Café", 0), ("Café", 0)]
        );
        assert!(find_plain_frame_tags(text, &[], &[]).is_empty());
    }

    #[test]
    fn another_overlapping_occurrence_can_survive_exclusion() {
        let tags = [tag(2, "Home Home")];
        assert_eq!(
            find_plain_frame_tags("Home Home Home", &tags, &[0..4]),
            [(5..14, 0)]
        );
    }

    #[test]
    fn typed_spec_preserves_world_coordinates_and_normalizes_display() {
        let tag = FrameTag::from_spec(&json!({
            "component": "design_frame",
            "frame": { "id": 51, "name": "Mobile\nCheckout", "x": -0.0, "y": -17.25 }
        }))
        .unwrap();
        assert_eq!(tag.reference().id, 51);
        assert_eq!(tag.reference().name, "Mobile\nCheckout");
        assert_eq!(tag.title(), "Mobile Checkout");
        assert_eq!(tag.coordinates(), "X 0 · Y -17.3");
        assert_eq!(tag.reference().y, -17.25);
    }

    #[test]
    fn long_labels_do_not_prevent_wrapping_on_a_narrow_column() {
        let tags: Vec<_> = (1..=3)
            .map(|id| FrameTag::from_spec(&json!({
                "component": "design_frame",
                "frame": { "id": id, "name": "Editable very long localized design label", "x": -0.03125, "y": 102.12345 }
            })).unwrap())
            .collect();
        assert_eq!(FrameTag::chip_width_limit(60.), 60.);
        assert_eq!(FrameTag::chip_width_limit(600.), CHIP_MAX_WIDTH);
        assert_eq!(
            estimated_strip_height(&tags, 600.),
            STRIP_PAD_V + CHIP_HEIGHT
        );
        assert_eq!(
            estimated_strip_height(&tags, 90.),
            STRIP_PAD_V + 3. * CHIP_HEIGHT + 2. * CHIP_GAP
        );
        assert_eq!(tags[0].coordinates(), "X 0 · Y 102.1");
    }

    #[test]
    fn repeated_stable_ids_refresh_the_original_chip_only() {
        let frame = |id, name| {
            FrameTag::from_spec(&json!({
                "component": "design_frame",
                "frame": { "id": id, "name": name, "x": 35.54, "y": 0 }
            }))
            .unwrap()
        };
        let mut tags = Vec::new();
        for tag in [frame(21, "Old"), frame(22, "Second"), frame(21, "New")] {
            tag.push_into(&mut tags);
        }
        assert_eq!(
            tags.iter().map(FrameTag::title).collect::<Vec<_>>(),
            ["New", "Second"]
        );
        assert_eq!(tags[0].reference().id, 21);
    }

    #[test]
    fn same_frame_id_on_other_boards_is_not_deduplicated() {
        let scoped = |board: &str, name: &str| {
            FrameTag::from_spec(&json!({
                "component": "design_frame",
                "frame": {"id":7, "name":name, "x":0., "y":0., "board_chat_id":board}
            }))
            .unwrap()
        };
        let mut tags = Vec::new();
        scoped("chat-a", "Alpha").push_into(&mut tags);
        scoped("chat-b", "Beta").push_into(&mut tags);
        scoped("chat-a", "New Alpha").push_into(&mut tags);
        assert_eq!(tags.len(), 2);
        let matches = find_plain_frame_tags("New Alpha and Beta.", &tags, &[]);
        assert_eq!(matches, vec![(0..9, 0), (14..18, 1)]);
    }

    #[test]
    fn malformed_references_do_not_render() {
        for frame in [
            json!({"id": 4, "name": "Frame", "x": "0", "y": 25}),
            json!({"id": 4, "name": " ", "x": 0, "y": 25}),
            json!({"id": 4, "name": "Frame", "x": -1e12, "y": 25}),
            json!({"id": 4, "name": "Frame", "x": 0}),
        ] {
            assert!(
                FrameTag::from_spec(&json!({"component": "design_frame", "frame": frame}))
                    .is_none()
            );
        }
    }
}
