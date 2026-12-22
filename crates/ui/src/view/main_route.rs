//! Single source of truth for the work surface beneath window overlays.
//! These are transient view selections, never a persisted chat or route ID.
use super::KeelWindow;

pub(super) const WORKSPACE_MAX_WIDTH: f32 = 1040.;

pub(super) fn workspace_gutter() -> gpui::Pixels {
    crate::style::zpx(24.)
}

pub(super) fn workspace_header_top() -> gpui::Pixels {
    crate::style::HEADER_HEIGHT + crate::style::zpx(8.)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MainPage {
    #[default]
    Chat,
    ProjectHome,
    Skills,
    Mcp,
    Automations,
    Bots,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MainRoute {
    #[default]
    Chat,
    NewChat,
    ProjectHome,
    Skills,
    Mcp,
    Automations,
    Bots,
    BotChat,
}

impl MainPage {
    fn resolve(self, bot: bool, empty: bool, awaiting_question: bool) -> MainRoute {
        match self {
            Self::Chat if bot => MainRoute::BotChat,
            Self::Chat if empty && !awaiting_question => MainRoute::NewChat,
            Self::Chat => MainRoute::Chat,
            Self::ProjectHome => MainRoute::ProjectHome,
            Self::Skills => MainRoute::Skills,
            Self::Mcp => MainRoute::Mcp,
            Self::Automations => MainRoute::Automations,
            Self::Bots => MainRoute::Bots,
        }
    }
}

impl MainRoute {
    pub(super) fn motion_rank(self) -> u8 {
        // Conversation destinations share one canvas. Their sidebar indicator
        // and the new-chat composer already communicate the transition.
        match self {
            Self::Chat | Self::NewChat | Self::Bots | Self::BotChat => 0,
            Self::ProjectHome => 2,
            Self::Skills => 3,
            Self::Mcp => 4,
            Self::Automations => 6,
        }
    }

    pub(super) fn uses_message_dock(self) -> bool {
        matches!(self, Self::Chat | Self::BotChat)
    }

    pub(super) fn allows_right_panel(self) -> bool {
        self == Self::Chat
    }

}

/// Direct messages use the same conversation's panel in-place in both layouts.
/// The Team inbox must point at that exact teammate, not a pending/creator slot.
pub(super) fn allows_teammate_panel(route: MainRoute, selected_owner: bool, is_creator: bool) -> bool {
    route == MainRoute::BotChat || (route == MainRoute::Bots && selected_owner && !is_creator)
}

impl KeelWindow {
    pub(super) fn workspace_titlebar_left(&self, expanded_inset: f32) -> f32 {
        use crate::style::zpx;
        let open = if self.sidebar_toggling() {
            self.sidebar_open_now()
        } else if self.state.ui_settings.sidebar_collapsed {
            0.
        } else {
            1.
        };
        let collapsed = f32::from(self.traffic_lights_inset() + zpx(38.));
        let expanded = f32::from(zpx(expanded_inset));
        (1. - open) * collapsed + open * expanded
    }

    pub(super) fn main_page(&self) -> MainPage {
        self.main_page
    }

    pub(super) fn enter_main_page(&mut self, destination: MainPage) {
        self.close_pages();
        self.main_page = destination;
    }

    pub(super) fn leave_project_home(&mut self) {
        self.projects.close_home(&mut self.state);
        if self.main_page == MainPage::ProjectHome {
            self.main_page = MainPage::Chat;
        }
    }

    pub(super) fn question_dock_visible(&self) -> bool {
        self.current_panel().is_some()
            || self.current_chat.as_ref().is_some_and(|chat| {
                self.active_status() == Some(keel_proto::ChatStatus::AwaitingInput)
                    && !self.question_resolved.contains(chat)
            })
    }

    pub(super) fn main_route(&self) -> MainRoute {
        let on_chat = self.main_page == MainPage::Chat;
        self.main_page.resolve(
            on_chat && self.active_bot().is_some(),
            on_chat && self.hero_visible(),
            on_chat && self.question_dock_visible(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_pages_never_fall_through_to_hero_or_bot_chat() {
        assert_eq!(
            MainPage::Skills.resolve(true, true, false),
            MainRoute::Skills
        );
        assert_eq!(
            MainPage::ProjectHome.resolve(true, true, false),
            MainRoute::ProjectHome
        );
        assert_eq!(MainPage::Mcp.resolve(true, true, true), MainRoute::Mcp);
        assert_eq!(
            MainPage::Automations.resolve(false, true, true),
            MainRoute::Automations
        );
        assert_eq!(MainPage::Bots.resolve(true, true, false), MainRoute::Bots);
    }

    #[test]
    fn teammate_panel_requires_an_owned_conversation_not_just_the_team_page() {
        for route in [MainRoute::Chat, MainRoute::NewChat, MainRoute::Skills, MainRoute::Mcp,
            MainRoute::ProjectHome, MainRoute::Automations] {
            assert!(!allows_teammate_panel(route, true, false));
        }
        assert!(!allows_teammate_panel(MainRoute::Bots, false, false));
        assert!(!allows_teammate_panel(MainRoute::Bots, true, true));
        assert!(allows_teammate_panel(MainRoute::Bots, true, false));
        assert!(allows_teammate_panel(MainRoute::BotChat, false, false));
        assert!(allows_teammate_panel(MainRoute::BotChat, false, true));
    }

    #[test]
    fn sidebar_switches_keep_the_conversation_pane_stationary() {
        for route in [MainRoute::NewChat, MainRoute::Bots, MainRoute::BotChat] {
            assert_eq!(route.motion_rank(), MainRoute::Chat.motion_rank());
        }
    }

    #[test]
    fn only_an_ordinary_chat_has_unscoped_workbench_shortcuts() {
        assert!(
            MainPage::Chat
                .resolve(false, false, false)
                .allows_right_panel()
        );
        assert!(
            !MainPage::Chat
                .resolve(true, false, false)
                .allows_right_panel()
        );
        assert!(
            !MainPage::Chat
                .resolve(false, true, false)
                .allows_right_panel()
        );
        assert!(
            !MainPage::Skills
                .resolve(false, true, false)
                .allows_right_panel()
        );
        assert_eq!(MainPage::Chat.resolve(false, true, true), MainRoute::Chat);
        assert_eq!(
            MainRoute::Chat.motion_rank(),
            MainRoute::NewChat.motion_rank()
        );
    }
}
