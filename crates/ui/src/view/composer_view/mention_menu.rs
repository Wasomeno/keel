//! Presentation copy for the composer’s native @ picker.

/// Describe the same information that is visible, without announcing empty metadata.
pub(super) fn bot_label(name: &str, tagline: &str, model: Option<&str>) -> String {
    let mut parts = vec!["Teammate", name];
    parts.extend(
        [Some(tagline), model]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|v| !v.is_empty()),
    );
    parts.join(", ")
}

/// Only @ suggestions require actual results; the slash guide has its own states.
pub(super) fn show_popup(slash: bool, match_count: usize) -> bool {
    slash || match_count > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mention_popup_requires_a_result_but_slash_keeps_its_guide() {
        assert!(!show_popup(false, 0));
        assert!(show_popup(false, 1));
        assert!(show_popup(true, 0));
    }

    #[test]
    fn mention_teammate_accessible_label_preserves_hierarchy_without_empty_metadata() {
        assert_eq!(bot_label("Scout", "  ", None), "Teammate, Scout");
        assert_eq!(
            bot_label("Scout", "Find sources", Some(" Terra ")),
            "Teammate, Scout, Find sources, Terra"
        );
    }
}
