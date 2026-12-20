//! Keel chrome, Lucide-derived (ISC) controls, and brand marks, embedded for GPUI.
//! Use the shared size scale for chrome. Filled transport symbols and active
//! sparkle/star variants encode distinct states; DocumentSheet is a filled
//! file-type mark. Keep these intentional exceptions distinct from outlines.
//! Public asset IDs are kept stable: AgentOff, Moon, Pause, Power, RepoNode,
//! SidebarClose, SidebarOpen and Sun are registered but have no Rust view callers.
//! Keep these state/transport variants available without making them menu defaults.

use std::borrow::Cow;

use gpui::{
    App, AssetSource, Bounds, Element, ElementId, GlobalElementId, Hitbox, InspectorElementId,
    IntoElement, LayoutId, Pixels, SharedString, StyleRefinement, Styled, Svg, Transformation,
    Window, svg,
};

macro_rules! icons {
    ($($variant:ident => $file:literal),* $(,)?) => {
        /// An icon in `crates/ui/assets/icons`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon { $($variant),* }

        impl Icon {
            pub const ALL: &[Icon] = &[$(Icon::$variant),*];

            pub fn path(self) -> &'static str {
                match self { $(Icon::$variant => concat!("icons/", $file, ".svg")),* }
            }

            fn bytes(path: &str) -> Option<&'static [u8]> {
                match path {
                    $(concat!("icons/", $file, ".svg") => Some(include_bytes!(concat!("../assets/icons/", $file, ".svg"))),)*
                    _ => None,
                }
            }
        }
    };
}

icons! {
    Plus => "plus",
    Minus => "minus",
    SessionReply => "session-reply",
    SessionUnlink => "session-unlink",
    Ellipsis => "ellipsis",
    ChevronDown => "chevron-down",
    Close => "close",
    Check => "check",
    Folder => "folder",
    ProjectLayers => "project-layers",
    Archive => "inbox",
    Send => "arrow-up",
    Stop => "square",
    Rectangle => "rectangle",
    Alert => "triangle-alert",
    Tool => "square-terminal",
    SidebarClose => "panel-left-close",
    SidebarOpen => "panel-left-open",
    PanelLeft => "panel-left",
    PanelRight => "panel-right",
    Spinner => "loader-circle",
    Copy => "copy",
    Sun => "sun",
    Moon => "moon",
    Settings => "settings",
    Branch => "git-branch",
    GitCompare => "git-compare",
    Paperclip => "paperclip",
    Image => "image",
    Back => "arrow-left",
    Forward => "arrow-right",
    ArrowUpRight => "arrow-up-right",
    Monitor => "monitor",
    Trash => "trash-2",
    File => "file",
    DocumentSheet => "document-sheet",
    FileDiff => "file-diff",
    GitLab => "git-pull-request",
    Issue => "circle-dot",
    RepoNode => "repo-node",
    Comment => "message-square",
    SidebarChats => "sidebar-chats",
    SidebarTeam => "sidebar-team",
    FileCode => "file-code",
    FileJson => "file-json",
    FileText => "file-text",
    Brain => "brain",
    BookOpen => "book-open",
    PenLine => "pen-line",
    Puzzle => "puzzle",
    Plug => "plug",
    // The effort chip: one sparkle per level lit.
    Sparkle => "sparkle",
    SparkleFilled => "sparkle-filled",
    Globe => "globe",
    Camera => "camera",
    PointerClick => "mouse-pointer-click",
    Keyboard => "keyboard",
    Mouse => "mouse",
    Reload => "rotate-cw",
    External => "external-link",
    Expand => "maximize-2",
    Shrink => "minimize-2",
    Power => "power",
    Timer => "timer",
    Info => "info",
    Pause => "pause",
    Reset => "rotate-ccw",
    Shuffle => "shuffle",
    History => "history",
    Star => "star",
    StarFilled => "star-filled",
    CloudOff => "cloud-off",
    Eye => "eye",
    EyeOff => "eye-off",
    LayerLock => "lock-keyhole",
    LayerUnlock => "lock-keyhole-open",
    Clipboard => "clipboard",
    Search => "search",
    FilePen => "file-pen",
    FilePlus => "file-plus",
    ScanText => "scan-text",
    Presentation => "presentation",
    PanelTopPen => "panel-top-pen",
    LayoutTemplate => "layout-template",
    ListChecks => "list-checks",
    Agent => "bot",
    Circle => "circle",
    Terminal => "terminal",
    MoveRight => "move-right",
    List => "list",
    TableGrid => "table-grid",
    FilterLines => "filter-lines",
    ArrowDown => "arrow-down",
    ArrowUpDown => "arrow-up-down",
    TabPlus => "tab-plus",
    AppWindow => "app-window",
    Code => "code",
    ScrollText => "scroll-text",
    Network => "network",
    ListTree => "list-tree",
    FolderTree => "folder-tree",
    Dialog => "message-square-warning",
    AgentOff => "bot-off",
    Play => "play",
    Volume2 => "volume-2",
    ChartColumn => "chart-column",
    ChartLine => "chart-line",
    // Bespoke duotone/filled sidebar navigation glyphs.
    NavNewChat => "nav-new-chat",
    NavNewChatActive => "nav-new-chat-active",
    NavTools => "nav-tools",
    NavToolsActive => "nav-tools-active",
    NavBots => "nav-bots",
    NavBotsActive => "nav-bots-active",
    NavSkills => "nav-skills",
    NavSkillsActive => "nav-skills-active",
    NavMcp => "nav-mcp",
    NavMcpActive => "nav-mcp-active",
    NavAutomations => "nav-automations",
    NavAutomationsActive => "nav-automations-active",
    NavSettings => "nav-settings",
    NavSettingsActive => "nav-settings-active",
    // Outline/filled state pairs share a 24px viewport and optical anchor.
    SettingsNotificationsOutline => "settings-notifications-outline",
    SettingsShortcutsOutline => "settings-shortcuts-outline",
    SettingsAccountsOutline => "settings-accounts-outline",
    GitCompareActive => "git-compare-active",
    ToolActive => "square-terminal-active",
    FileActive => "file-active",
    CommentActive => "message-square-active",
    DesignFramesOutline => "design-frames-outline",
    ModelingOutline => "modeling-outline",
    GlobeActive => "globe-active",
    BrowserOutline => "browser-outline",
    DesignBankOutline => "design-bank-outline",
    NetworkActive => "network-active",
    PanelLeftActive => "panel-left-active",
    PanelRightActive => "panel-right-active",
    SettingsNotifications => "settings-notifications",
    SettingsShortcuts => "settings-shortcuts",
    SettingsAccounts => "settings-accounts",
    // Bespoke hierarchical glyphs for Built-in Skills and Built-in MCPs.
    BuiltinWordOutline => "builtin-word-outline",
    BuiltinPdfCreateOutline => "builtin-pdf-create-outline",
    BuiltinPdfEditOutline => "builtin-pdf-edit-outline",
    BuiltinPdfExtractOutline => "builtin-pdf-extract-outline",
    BuiltinSlidesCreateOutline => "builtin-slides-create-outline",
    BuiltinSlidesEditOutline => "builtin-slides-edit-outline",
    BuiltinSlidesExtractOutline => "builtin-slides-extract-outline",
    BuiltinDocDesignOutline => "builtin-doc-design-outline",
    BuiltinWord => "builtin-word",
    BuiltinPdfCreate => "builtin-pdf-create",
    BuiltinPdfEdit => "builtin-pdf-edit",
    BuiltinPdfExtract => "builtin-pdf-extract",
    BuiltinSlidesCreate => "builtin-slides-create",
    BuiltinSlidesEdit => "builtin-slides-edit",
    BuiltinSlidesExtract => "builtin-slides-extract",
    BuiltinDocDesign => "builtin-doc-design",
    BuiltinDesignFrames => "builtin-design-frames",
    BuiltinModeling => "builtin-modeling",
    BuiltinBrowser => "builtin-browser",
    BuiltinDesignBank => "builtin-design-bank",
    // Provider logos: Lobe Icons / models.dev (MIT); Command Code from commandcode.ai.
    LogoAntigravity => "logo-antigravity",
    LogoClaude => "logo-claude",
    // Factory Droid's official Zed mark, in its theme-aware ACP Registry rendering:
    // https://github.com/Factory-AI/factory-zed-extension/blob/main/droid-zed.svg
    // https://cdn.agentclientprotocol.com/registry/v1/latest/factory-droid.svg
    LogoFactoryDroid => "logo-factory-droid",
    LogoOpenAi => "logo-openai",
    LogoGrok => "logo-grok",
    LogoKeel => "logo-keel",
    StampRing => "stamp-ring",
    LogoCommandCode => "logo-command-code",
    LogoOpenCode => "logo-opencode",
    LogoCopilot => "logo-copilot",
    LogoMiniMax => "logo-minimax",
    LogoNeuralWatt => "logo-neuralwatt",
    LogoGoogle => "logo-google",
    LogoMistral => "logo-mistral",
    LogoDeepSeek => "logo-deepseek",
    LogoOpenRouter => "logo-openrouter",
    LogoZai => "logo-zai",
    LogoAlibaba => "logo-alibaba",
    LogoMoonshot => "logo-moonshot",
}

/// The shared zoom-aware scale for standard interface glyphs.
#[derive(Clone, Copy, Debug)]
pub enum IconSize {
    Xs,
    Sm,
    Md,
    Lg,
}

impl IconSize {
    pub fn px(self) -> Pixels {
        crate::style::zpx(match self {
            Self::Xs => 12.,
            Self::Sm => 14.,
            Self::Md => 16.,
            Self::Lg => 20.,
        })
    }
}

impl Icon {
    pub fn sized(self, size: IconSize) -> IconSvg {
        self.el(size.px())
    }

    /// Monochrome icon in the surrounding text color (hover included), or
    /// its own `text_color` when set.
    pub fn el(self, size: Pixels) -> IconSvg {
        IconSvg(svg().path(self.path()).size(size).flex_none())
    }
}

impl Icon {
    /// Built-in marks keep their solid style in detail views and switch to an
    /// outline only in selectable rows, where the fill carries meaning.
    pub fn selection_outline(self) -> Self {
        match self {
            Self::BuiltinWord => Self::BuiltinWordOutline,
            Self::BuiltinPdfCreate => Self::BuiltinPdfCreateOutline,
            Self::BuiltinPdfEdit => Self::BuiltinPdfEditOutline,
            Self::BuiltinPdfExtract => Self::BuiltinPdfExtractOutline,
            Self::BuiltinSlidesCreate => Self::BuiltinSlidesCreateOutline,
            Self::BuiltinSlidesEdit => Self::BuiltinSlidesEditOutline,
            Self::BuiltinSlidesExtract => Self::BuiltinSlidesExtractOutline,
            Self::BuiltinDocDesign => Self::BuiltinDocDesignOutline,
            Self::BuiltinBrowser => Self::BrowserOutline,
            Self::BuiltinDesignBank => Self::DesignBankOutline,
            Self::BuiltinDesignFrames => Self::DesignFramesOutline,
            Self::BuiltinModeling => Self::ModelingOutline,
            icon => icon,
        }
    }

    /// The logo for a model provider ID or display name, or `None` for custom/unknown providers.
    pub fn provider_logo(name_or_id: &str) -> Option<Icon> {
        match name_or_id.trim().to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => Some(Icon::LogoClaude),
            "openai" | "openai-codex" => Some(Icon::LogoOpenAi),
            "github-copilot" | "github copilot" | "copilot" => Some(Icon::LogoCopilot),
            "commandcode" | "command-code" | "command code" => Some(Icon::LogoCommandCode),
            "opencode" | "opencode-go" | "opencode go" => Some(Icon::LogoOpenCode),
            "xai" | "x-ai" | "grok" => Some(Icon::LogoGrok),
            "antigravity" => Some(Icon::LogoAntigravity),
            "minimax" | "minimaxai" => Some(Icon::LogoMiniMax),
            "neuralwatt" => Some(Icon::LogoNeuralWatt),
            "google" | "gemini" | "vertex" | "vertexai" => Some(Icon::LogoGoogle),
            "mistral" | "mistralai" => Some(Icon::LogoMistral),
            "deepseek" => Some(Icon::LogoDeepSeek),
            "openrouter" => Some(Icon::LogoOpenRouter),
            "zai" | "z-ai" | "z.ai" | "zai-org" | "zhipu" => Some(Icon::LogoZai),
            "alibaba" | "qwen" => Some(Icon::LogoAlibaba),
            "moonshot" | "moonshotai" | "kimi" => Some(Icon::LogoMoonshot),
            _ => None,
        }
    }

    /// The logo for a model provider ID (Settings → Accounts); a bot for any other.
    pub fn provider(id: &str) -> Icon {
        Self::provider_logo(id).unwrap_or(Icon::Agent)
    }

    /// The native or external agent mark; a terminal for unknown harnesses.
    pub fn harness(id: &str) -> Icon {
        match id {
            "keel" => Icon::LogoKeel,
            "acp_factory" => Icon::LogoFactoryDroid,
            // These vendor marks are already bundled for model providers and match
            // the linework of the Antigravity and Claude Code ACP Registry marks.
            "acp_antigravity" => Icon::LogoAntigravity,
            "acp_claude" => Icon::LogoClaude,
            _ => Icon::Tool,
        }
    }
}

impl Icon {
    /// The icon for a referenced path: a folder (trailing `/`), or a file by
    /// its kind: code, data, prose, image, anything else.
    pub fn for_path(path: &str) -> Icon {
        if path.ends_with('/') {
            return Icon::Folder;
        }
        let ext = path
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "py" | "go" | "rb" | "java" | "kt"
            | "swift" | "c" | "h" | "cpp" | "cs" | "php" | "vue" | "svelte" | "html" | "css"
            | "scss" | "sh" | "sql" => Icon::FileCode,
            "json" | "yaml" | "yml" | "toml" | "xml" | "csv" | "lock" | "env" => Icon::FileJson,
            "md" | "mdx" | "txt" | "rst" | "pdf" | "doc" | "docx" | "rtf" | "odt" => Icon::FileText,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" => Icon::Image,
            _ => Icon::File,
        }
    }
}

impl IntoElement for Icon {
    type Element = IconSvg;
    fn into_element(self) -> IconSvg {
        self.el(gpui::px(14.))
    }
}

/// An `Svg` that inherits the text color. gpui's `Svg` paints only with a
/// color set on itself and ignores its parents', which left every icon
/// invisible; this fills that color in from the text style at paint time.
pub struct IconSvg(Svg);

impl IconSvg {
    pub fn with_transformation(self, transformation: Transformation) -> Self {
        Self(self.0.with_transformation(transformation))
    }
}

impl Styled for IconSvg {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl IntoElement for IconSvg {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for IconSvg {
    type RequestLayoutState = <Svg as Element>::RequestLayoutState;
    type PrepaintState = <Svg as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.0.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.0.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.0.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        self.0
            .prepaint(id, inspector_id, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let style = self.0.style();
        if style.text.color.is_none() {
            style.text.color = Some(window.text_style().color);
        }
        self.0
            .paint(id, inspector_id, bounds, layout, hitbox, window, cx)
    }
}

/// The new-chat hero background.
pub const HERO_IMAGE: &str = "hero.jpg";
/// Its bytes, embedded.
pub const HERO_BYTES: &[u8] = include_bytes!("../assets/hero.jpg");

/// Bundled MCP product marks (`crates/ui/assets/mcp-logos`), when a GitHub
/// org avatar is a wordmark, photo, or the wrong product.
pub fn mcp_logo_path(icon: &str) -> Option<&'static str> {
    match icon {
        "playwright" => Some("mcp-logos/playwright.png"),
        "tavily" => Some("mcp-logos/tavily.png"),
        _ => None,
    }
}

fn mcp_logo_bytes(path: &str) -> Option<&'static [u8]> {
    match path {
        "mcp-logos/playwright.png" => Some(include_bytes!("../assets/mcp-logos/playwright.png")),
        "mcp-logos/tavily.png" => Some(include_bytes!("../assets/mcp-logos/tavily.png")),
        _ => None,
    }
}

/// Asset source for the window: the embedded icons and images.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if path == HERO_IMAGE {
            return Ok(Some(Cow::Borrowed(HERO_BYTES)));
        }
        if let Some(bytes) = crate::background::chat_asset_bytes(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = mcp_logo_bytes(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        Ok(Icon::bytes(path).map(Cow::Borrowed))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .iter()
            .map(|icon| icon.path())
            .filter(|p| p.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads_as_svg() {
        for icon in Icon::ALL {
            let bytes = Assets
                .load(icon.path())
                .unwrap()
                .unwrap_or_else(|| panic!("{icon:?} missing"));
            assert!(bytes.starts_with(b"<svg"), "{icon:?} is not an svg");
        }
        assert!(Assets.load("icons/nope.svg").unwrap().is_none());
    }

    #[test]
    fn external_harnesses_use_their_vendor_marks() {
        for (id, path) in [
            ("acp_factory", "icons/logo-factory-droid.svg"),
            ("acp_antigravity", "icons/logo-antigravity.svg"),
            ("acp_claude", "icons/logo-claude.svg"),
        ] {
            let icon = Icon::harness(id);
            assert_eq!(icon.path(), path);
            assert!(Icon::bytes(path).unwrap().starts_with(b"<svg"));
        }
        assert_eq!(Icon::harness("keel"), Icon::LogoKeel);
        assert_eq!(Icon::harness("other"), Icon::Tool);
    }

    #[test]
    fn bundled_mcp_logos_are_png() {
        for name in ["playwright", "tavily"] {
            let path = mcp_logo_path(name).expect(name);
            let bytes = Assets
                .load(path)
                .unwrap()
                .unwrap_or_else(|| panic!("{name} missing"));
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "{name} is not a png"
            );
        }
        assert!(mcp_logo_path("not-a-logo").is_none());
        assert!(Assets.load("mcp-logos/nope.png").unwrap().is_none());
    }
}
