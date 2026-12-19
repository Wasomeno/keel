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
        // Hero ↔ chat has its own composer hand-off; switching between them
        // must not also replay a full-page slide.
        match self {
            Self::Chat | Self::NewChat => 0,
            Self::Bots => 1,
            Self::ProjectHome => 2,
            Self::Skills => 3,
            Self::Mcp => 4,
            Self::BotChat => 5,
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
        if matches!(
            destination,
            MainPage::Skills | MainPage::Mcp | MainPage::Automations
        ) && self.state.is_section_collapsed("tools")
        {
            self.animate_sidebar_fold("sec:tools".into(), true);
            self.state.toggle_section_collapsed("tools");
        }
        self.main_page = destination;
    }

    pub(super) fn leave_project_home(&mut self) {
        self.projects.close_home();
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
    fn only_an_ordinary_chat_can_mount_the_right_panel() {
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
