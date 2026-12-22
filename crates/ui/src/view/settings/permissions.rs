//! Defaults for permission requests from external agents.

use gpui::{Context, IntoElement, div, prelude::*};
use keel_theme::Tokens;

use super::KeelWindow;
use super::controls::{SegmentedGroup, card_group_header, setting_row_info, settings_card};

#[derive(Clone, Copy)]
enum Scope {
    Chat,
    Teammate,
}

impl KeelWindow {
    pub(super) fn render_permissions_tab(&self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let settings = &self.state.ui_settings;
        let rows = [
            (
                Scope::Chat,
                "external-chat-permission",
                "Main chats",
                "New chats with an external agent. Tagged teammates follow the chat’s permissions.",
                settings.auto_approve_external_chats,
            ),
            (
                Scope::Teammate,
                "external-teammate-permission",
                "Teammate DMs",
                "New DMs and existing DMs when you switch to another external agent.",
                settings.auto_approve_external_teammates,
            ),
        ]
        .map(|(scope, id, label, hint, current)| {
            let control = self.render_segmented_control(
                SegmentedGroup::labeled(id, label),
                &[("Ask first", false), ("Auto-approve", true)],
                current,
                102.,
                t,
                cx,
                move |this, approve, _| {
                    if current == approve {
                        return;
                    }
                    let mut next = this.state.ui_settings.clone();
                    match scope {
                        Scope::Chat => next.auto_approve_external_chats = approve,
                        Scope::Teammate => next.auto_approve_external_teammates = approve,
                    }
                    if let Err(err) = next.write_to(&this.state.data_dir.join("ui-settings.json")) {
                        this.report("Couldn’t save permissions", err.to_string());
                        return;
                    }
                    if matches!(scope, Scope::Chat)
                        && this.current_chat.is_none()
                        && this.selected_harness_is_external()
                    {
                        this.selected_permission = next.external_chat_permission();
                    }
                    this.state.ui_settings = next;
                },
            );
            setting_row_info(t, label, Some(hint), control.into_any_element())
        });

        div()
            .flex()
            .flex_col()
            .child(card_group_header("External agents", None, None, t))
            .child(settings_card(rows, t))
    }
}

#[cfg(test)]
mod tests {
    use keel_proto::{PermissionMode, UiSettings};

    #[test]
    fn external_permission_defaults_are_independent_and_opt_in() {
        let mut prefs: UiSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.external_chat_permission(), PermissionMode::Ask);
        assert_eq!(prefs.external_teammate_permission(), PermissionMode::Ask);
        prefs.auto_approve_external_chats = true;
        let mut saved: UiSettings =
            serde_json::from_value(serde_json::to_value(prefs).unwrap()).unwrap();
        assert_eq!(saved.external_chat_permission(), PermissionMode::FullAccess);
        assert_eq!(saved.external_teammate_permission(), PermissionMode::Ask);
        saved.auto_approve_external_chats = false;
        saved.auto_approve_external_teammates = true;
        assert_eq!(saved.external_chat_permission(), PermissionMode::Ask);
        assert_eq!(
            saved.external_teammate_permission(),
            PermissionMode::FullAccess
        );
    }
}
