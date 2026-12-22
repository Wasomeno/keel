//! `ui-settings.json` schema and helpers.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// A harness's last model, thinking effort, and permission mode.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HarnessPrefs {
    #[serde(default)]
    pub model: String,
    /// `model`'s display name, so the chip reads right before the model list loads.
    #[serde(default)]
    pub model_name: String,
    #[serde(default)]
    pub effort: String,
    /// [`crate::PermissionMode`] name; a string so an unknown one reads as Ask
    /// instead of failing the whole file.
    #[serde(default)]
    pub permission: String,
}

/// Local, per-adapter sharing choices. Never written to a vendor profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentTools {
    pub builtins: bool,
    pub ui: bool,
    pub browser: bool,
    pub modeling: bool,
    pub design_bank: bool,
    pub design_frames: bool,
    pub skills: bool,
    pub user_servers: bool,
}

impl Default for AgentTools {
    fn default() -> Self {
        Self {
            builtins: true,
            ui: true,
            browser: true,
            modeling: true,
            design_bank: true,
            design_frames: true,
            skills: true,
            user_servers: false,
        }
    }
}

/// `ui-settings.json`. Absent `theme` follows the system appearance.
/// Absent `reduced_motion` follows the OS setting.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UiSettings {
    #[serde(rename = "openTabs", default)]
    pub open_tabs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduced_motion: Option<bool>,
    /// Sidebar width in logical pixels; absent is the default width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<f32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sidebar_collapsed: bool,
    /// Composer drafts keyed by chat id. Device-local, not a document field.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub drafts: BTreeMap<String, String>,
    /// UI zoom factor (⌘+ / ⌘-); absent is 1.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
    /// What was last picked per harness id, for a new chat on that harness.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harness_prefs: BTreeMap<String, HarnessPrefs>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_tools: BTreeMap<String, AgentTools>,
    /// External agent requests only. Existing chats keep their own permission.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_approve_external_chats: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_approve_external_teammates: bool,
    /// The model menu's "Recent": the last few model ids picked per
    /// harness id, newest first.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recent_models: BTreeMap<String, Vec<String>>,
    /// The model menu's open provider sections per harness id. Absent: only
    /// the current model's provider starts open.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub open_model_providers: BTreeMap<String, Vec<String>>,
    /// Settings → Notifications. Absent (older files) is every default.
    #[serde(default, skip_serializing_if = "NotifySettings::is_default")]
    pub notifications: NotifySettings,
    /// Use a separate key from the legacy `background` so upgrades start on Auto.
    /// Absent follows the resolved theme.
    #[serde(
        rename = "bundled_background",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub background: Option<String>,
    /// How much the background is darkened, 0 (none) to [`MAX_BACKGROUND_DIM`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_dim: Option<f32>,
    /// Legacy chat glow preference retained for older clients.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat_glow_off: bool,
    /// Settings → Connections → Dotify: remind me when Keel has been busy
    /// for 15 minutes on a workday and I'm not clocked in. Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dotify_nudge: bool,
    /// Sidebar space sections folded shut on this device, by space id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collapsed_spaces: Vec<String>,
    /// Top-level sidebar sections unfolded open on this device (`"projects"`, `"spaces"`, `"chats"`).
    /// Sections default to collapsed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expanded_sections: Vec<String>,
    /// Settings → Browser: the only sites agents may use in the browser
    /// pane (`example.com`, `localhost:3000`, …). Empty allows every site.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_allowed_sites: Vec<String>,
    /// Chats whose agents have the browser turned off (the pane's toggle).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_off_chats: Vec<String>,
    /// Settings → Updates. Absent means check. `Some(false)` turns checks off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_update: Option<bool>,
    /// Keep prompt cache warm while idle between turns. On by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_cache_warm: Option<bool>,
    /// Extended prompt cache retention (1 hour). Cache writes cost more. Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub longer_cache: bool,
    /// Minutes before an idle agent process is evicted. Default 15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_eviction_minutes: Option<u32>,
    /// Settings → Shortcuts: custom keybindings keyed by stable shortcut id
    /// (`"new_chat"`, `"toggle_sidebar"`, …). An empty string explicitly
    /// unbinds a shortcut; absent entries use the built-in default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcuts: BTreeMap<String, String>,
}

/// Strongest background dim the slider offers.
pub const MAX_BACKGROUND_DIM: f32 = 0.8;

/// What the Dock icon and sidebar rows show for chats that need you.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeStyle {
    /// How many chats need attention.
    #[default]
    Count,
    /// A dot, no number.
    Dot,
    None,
}

/// The alert sound.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundChoice {
    None,
    /// A macOS sound from `/System/Library/Sounds`, by name ("Glass").
    System(String),
    /// A file imported into the data dir, by file name under `sounds/`.
    Custom(String),
    /// [`DEFAULT_SOUND`].
    #[default]
    Default,
}

/// The sound `SoundChoice::Default` plays.
pub const DEFAULT_SOUND: &str = "Glass";

/// Settings → Notifications. Every field has a default, so a file that has
/// only some of them (or none) still loads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifySettings {
    /// An agent finished its turn.
    pub on_finished: bool,
    /// An agent asks a question or for permission.
    pub on_needs_input: bool,
    /// A turn ended in an error (or was cut off).
    pub on_error: bool,
    pub badge: BadgeStyle,
    /// Bounce the Dock icon once when an agent needs input.
    pub bounce: bool,
    /// A macOS notification banner.
    pub banner: bool,
    pub sound: SoundChoice,
    /// 0 to 1.
    pub volume: f32,
    /// Sound only while Keel isn't the focused app.
    pub sound_in_background_only: bool,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self {
            on_finished: true,
            on_needs_input: true,
            on_error: true,
            badge: BadgeStyle::Count,
            bounce: true,
            banner: false,
            sound: SoundChoice::Default,
            volume: 0.7,
            sound_in_background_only: true,
        }
    }
}

impl NotifySettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Explicit theme in `ui-settings.json`. System appearance is the absent value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    Light,
    Dark,
}

impl UiSettings {
    pub fn external_chat_permission(&self) -> crate::PermissionMode {
        if self.auto_approve_external_chats {
            crate::PermissionMode::FullAccess
        } else {
            crate::PermissionMode::Ask
        }
    }

    pub fn external_teammate_permission(&self) -> crate::PermissionMode {
        if self.auto_approve_external_teammates {
            crate::PermissionMode::FullAccess
        } else {
            crate::PermissionMode::Ask
        }
    }

    pub fn keep_cache_warm(&self) -> bool {
        self.keep_cache_warm.unwrap_or(true)
    }

    pub fn idle_eviction_minutes(&self) -> u32 {
        self.idle_eviction_minutes.unwrap_or(15)
    }

    pub fn read_from(path: &Path) -> Result<Self, std::io::Error> {
        let text = fs::read_to_string(path)?;
        serde_json::from_str(&text)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    pub fn write_to(&self, path: &Path) -> Result<(), std::io::Error> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, format!("{text}\n"))?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_from_before_notifications_still_load_with_defaults() {
        let old = r#"{"openTabs":["a"],"sidebar_collapsed":true,"drafts":{"a":"hi"},"hidden_harnesses":["codex"]}"#;
        let settings: UiSettings = serde_json::from_str(old).unwrap();
        assert_eq!(settings.open_tabs, vec!["a"]);
        assert_eq!(settings.notifications, NotifySettings::default());
        assert_eq!(
            (settings.background.as_deref(), settings.background_dim),
            (None, None)
        );
        // Untouched defaults are not written back.
        let written = serde_json::to_string(&settings).unwrap();
        assert!(
            !written.contains("notifications") && !written.contains("background"),
            "{written}"
        );
    }

    #[test]
    fn background_starts_on_auto_and_remembers_new_picks() {
        assert_eq!(UiSettings::default().background, None);
        let old = r#"{"background":"chat-silk.jpeg","background_dim":0.4}"#;
        let mut settings: UiSettings = serde_json::from_str(old).unwrap();
        assert_eq!(settings.background, None);
        assert_eq!(settings.background_dim, Some(0.4));

        settings.background = Some("chat-silk.jpeg".into());
        let saved = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            serde_json::from_str::<UiSettings>(&saved).unwrap(),
            settings
        );
    }

    #[test]
    fn partial_notification_settings_fill_in_the_rest() {
        let settings: UiSettings =
            serde_json::from_str(r#"{"notifications":{"badge":"dot","on_error":false}}"#).unwrap();
        let n = &settings.notifications;
        assert_eq!(
            (n.badge, n.on_error, n.on_finished, n.sound.clone()),
            (BadgeStyle::Dot, false, true, SoundChoice::Default)
        );
    }

    #[test]
    fn every_setting_round_trips() {
        let settings = UiSettings {
            notifications: NotifySettings {
                on_finished: false,
                on_needs_input: true,
                on_error: false,
                badge: BadgeStyle::None,
                bounce: false,
                banner: true,
                sound: SoundChoice::Custom("ding.wav".into()),
                volume: 0.25,
                sound_in_background_only: false,
            },
            background: Some("bg-1.jpg".into()),
            background_dim: Some(0.4),
            dotify_nudge: true,
            auto_update: Some(false),
            ..UiSettings::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<UiSettings>(&text).unwrap(), settings);
        for sound in [
            SoundChoice::None,
            SoundChoice::System("Ping".into()),
            SoundChoice::Default,
        ] {
            let text = serde_json::to_string(&sound).unwrap();
            assert_eq!(serde_json::from_str::<SoundChoice>(&text).unwrap(), sound);
        }
    }

    #[test]
    fn auto_update_is_on_unless_turned_off() {
        let old: UiSettings = serde_json::from_str(r#"{"openTabs":[],"theme":"dark"}"#).unwrap();
        assert_eq!(old.auto_update, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("auto_update"));
        let off: UiSettings = serde_json::from_str(r#"{"auto_update":false}"#).unwrap();
        assert_eq!(off.auto_update, Some(false));
        let text = serde_json::to_string(&off).unwrap();
        assert_eq!(
            serde_json::from_str::<UiSettings>(&text)
                .unwrap()
                .auto_update,
            Some(false)
        );
    }

    #[test]
    fn custom_shortcuts_round_trip_and_default_empty() {
        let old: UiSettings = serde_json::from_str(r#"{"openTabs":[]}"#).unwrap();
        assert!(old.shortcuts.is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("shortcuts"));

        let mut settings = UiSettings::default();
        settings
            .shortcuts
            .insert("new_chat".into(), "cmd-shift-n".into());
        settings.shortcuts.insert("stop_run".into(), String::new());
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<UiSettings>(&text).unwrap(), settings);
    }
}
