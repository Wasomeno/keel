//! Rank indexed captures from their metadata without reading any image assets.
use std::{collections::HashMap, sync::LazyLock};

use serde_json::Value;

// The indexer also appends these to broad tags. Look up the same labels by
// exact image digest so capture-specific words can outrank product metadata.
static SCREEN_ANNOTATIONS: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../tools/design-bank/annotations.json"
    ))
    .expect("valid checked-in Design Bank screen annotations")
});

pub(super) fn screen_annotation(row: &Value) -> Option<&'static str> {
    SCREEN_ANNOTATIONS
        .get(row["image"].as_str()?)
        .map(String::as_str)
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn store_slot(screen: &str) -> bool {
    screen
        .strip_prefix("store-")
        .is_some_and(|slot| !slot.is_empty() && slot.bytes().all(|ch| ch.is_ascii_digit()))
}

fn promotional(word: &str) -> bool {
    matches!(
        word,
        "landing" | "hero" | "marketing" | "promotion" | "promotional" | "branding"
    )
}

fn task_focus(word: &str) -> bool {
    matches!(
        word,
        "dashboard"
            | "workflow"
            | "checkout"
            | "confirm"
            | "confirmation"
            | "success"
            | "selected"
            | "selection"
            | "onboarding"
            | "settings"
            | "form"
            | "dialog"
            | "modal"
            | "kanban"
    )
}

pub(super) fn bank_score(
    query: &str,
    words: &[&str],
    product: &str,
    tags: &str,
    screen: &str,
    annotation: Option<&str>,
) -> usize {
    if words.is_empty() {
        return 0;
    }
    let product = product.to_lowercase();
    let screen = screen.to_lowercase();
    let annotation = annotation.unwrap_or_default().to_lowercase();
    let tags = tags.to_lowercase();

    // “store-2” is a listing position, not a substantive screen label.
    let labels: Vec<_> = tokens(if store_slot(&screen) { "" } else { &screen })
        .chain(tokens(&annotation))
        .collect();
    let tags: Vec<_> = tokens(&tags).collect();
    let exact_product = tokens(query).eq(tokens(&product));
    let mut score: usize = if exact_product { 12 } else { 0 };
    for (i, &word) in words.iter().enumerate() {
        if words[..i].contains(&word) {
            continue;
        }
        score += if labels.contains(&word) {
            8
        } else if word.len() >= 3 && labels.iter().any(|label| label.starts_with(word)) {
            4
        } else if product.contains(word) {
            3
        } else if tags.contains(&word) {
            2
        } else if tags.iter().any(|tag| tag.starts_with(word)) {
            1
        } else {
            0
        };
    }
    // A marketing capture is still discoverable, including by exact name or
    // an explicit landing/hero query. Don't demote genuine in-app screenshots
    // just because their provenance is an app store listing.
    if score > 0
        && !exact_product
        && words.iter().any(|word| task_focus(word))
        && !words.iter().any(|word| promotional(word))
        && labels.iter().any(|label| promotional(label))
    {
        score = score.saturating_sub(3).max(1);
    }
    score
}
