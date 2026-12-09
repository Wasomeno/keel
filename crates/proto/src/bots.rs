//! Persistent bots registry (`{data_dir}/bots.json`) and creature appearance model.
//!
//! Keel always ships with one built-in bot, **Dr. Keelee** (`dr-keelee`), who is the
//! sole creator of new bots. Newly created bots start with the default naked creature
//! appearance and can be customized freely from the Bot Customizer modal.

use serde::{Deserialize, Serialize};

/// File name under Keel's data directory.
pub const FILE: &str = "bots.json";

/// Built-in creator bot id. Always exists and cannot be deleted.
pub const DR_KEELEE_ID: &str = "dr-keelee";

/// Default display name for the built-in creator bot.
pub const DR_KEELEE_NAME: &str = "Dr. Keelee";

/// Default tagline for Dr. Keelee.
pub const DR_KEELEE_TAGLINE: &str = "Bot architect & lab director";

/// Prefix used when a created bot is registered as a parallel team subagent.
pub const BOT_SUBAGENT_PREFIX: &str = "bot:";

/// Stable subagent profile name for a created bot (`bot:<id>`).
pub fn bot_subagent_name(bot_id: &str) -> String {
    format!("{BOT_SUBAGENT_PREFIX}{}", bot_id.trim())
}

/// Extract the bot id from a team-bot subagent name (`bot:<id>`), if it is one.
pub fn bot_id_from_subagent(name: &str) -> Option<&str> {
    name.trim()
        .strip_prefix(BOT_SUBAGENT_PREFIX)
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// Creature body color theme (also tints messaging accents & studio backdrop).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotColor {
    #[default]
    Clay,
    Coral,
    Amber,
    Sage,
    Mint,
    Sky,
    Indigo,
    Plum,
}

impl BotColor {
    pub const ALL: &'static [Self] = &[
        Self::Clay,
        Self::Coral,
        Self::Amber,
        Self::Sage,
        Self::Mint,
        Self::Sky,
        Self::Indigo,
        Self::Plum,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Clay => "Clay",
            Self::Coral => "Coral",
            Self::Amber => "Amber",
            Self::Sage => "Sage",
            Self::Mint => "Mint",
            Self::Sky => "Sky",
            Self::Indigo => "Indigo",
            Self::Plum => "Plum",
        }
    }

    /// `(body_hex, shadow_hex, belly_hex, accent_rgba)`
    pub fn palette(self) -> (&'static str, &'static str, &'static str, u32) {
        match self {
            Self::Clay => ("#E9C7B0", "#CFA58B", "#F6E2D4", 0xC98862FF),
            Self::Coral => ("#F28B7A", "#D66857", "#FCC3B9", 0xE05E4BFF),
            Self::Amber => ("#F4C364", "#D9A13E", "#FCE1A6", 0xD98E24FF),
            Self::Sage => ("#92C298", "#6FA376", "#C8E4CB", 0x4E945BFF),
            Self::Mint => ("#6FD0BE", "#4BB09E", "#B8EDE3", 0x2F9E8BFF),
            Self::Sky => ("#78B7F5", "#5195DC", "#C2E0FC", 0x3482E0FF),
            Self::Indigo => ("#8D91F0", "#686CD4", "#CCCFFD", 0x5B5FE0FF),
            Self::Plum => ("#C78DE6", "#A467C7", "#E6C7F7", 0x9C57C4FF),
        }
    }

    /// Primary RGBA accent color for UI badges, rings, and message bubbles.
    pub fn accent_rgba(self) -> u32 {
        self.palette().3
    }
}

/// Creature clothing / attire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotAttire {
    #[default]
    Naked,
    Doctor,
    Hoodie,
    Suit,
    Overalls,
    Cape,
    Sweater,
}

impl BotAttire {
    pub const ALL: &'static [Self] = &[
        Self::Naked,
        Self::Doctor,
        Self::Hoodie,
        Self::Suit,
        Self::Overalls,
        Self::Cape,
        Self::Sweater,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Naked => "Naked",
            Self::Doctor => "Doctor Coat",
            Self::Hoodie => "Hoodie",
            Self::Suit => "Suit & Tie",
            Self::Overalls => "Overalls",
            Self::Cape => "Hero Cape",
            Self::Sweater => "Sweater",
        }
    }
}

/// Creature eye style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotEyes {
    #[default]
    Dot,
    Wide,
    Sleepy,
    Specs,
    Shades,
    Wink,
}

impl BotEyes {
    pub const ALL: &'static [Self] = &[
        Self::Dot,
        Self::Wide,
        Self::Sleepy,
        Self::Specs,
        Self::Shades,
        Self::Wink,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dot => "Classic",
            Self::Wide => "Curious",
            Self::Sleepy => "Chill",
            Self::Specs => "Lab Specs",
            Self::Shades => "Shades",
            Self::Wink => "Wink",
        }
    }
}

/// Creature hair style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHair {
    #[default]
    None,
    Einstein,
    Tuft,
    Spiky,
    Bob,
    Mohawk,
    Beanie,
}

impl BotHair {
    pub const ALL: &'static [Self] = &[
        Self::None,
        Self::Einstein,
        Self::Tuft,
        Self::Spiky,
        Self::Bob,
        Self::Mohawk,
        Self::Beanie,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Einstein => "Einstein",
            Self::Tuft => "Sprout",
            Self::Spiky => "Spiky",
            Self::Bob => "Sleek Bob",
            Self::Mohawk => "Mohawk",
            Self::Beanie => "Beanie",
        }
    }
}

/// Creature mustache / facial hair style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMustache {
    #[default]
    None,
    Einstein,
    Handlebar,
    Chevron,
    Pencil,
    Goatee,
}

impl BotMustache {
    pub const ALL: &'static [Self] = &[
        Self::None,
        Self::Einstein,
        Self::Handlebar,
        Self::Chevron,
        Self::Pencil,
        Self::Goatee,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Einstein => "Einstein",
            Self::Handlebar => "Handlebar",
            Self::Chevron => "Chevron",
            Self::Pencil => "Pencil",
            Self::Goatee => "Goatee",
        }
    }
}

/// Creature body size / proportions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl BotSize {
    pub const ALL: &'static [Self] = &[Self::Small, Self::Medium, Self::Large];

    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "Small",
            Self::Medium => "Medium",
            Self::Large => "Large",
        }
    }

    /// Relative SVG scale multiplier for the creature inside its canvas.
    pub fn scale(self) -> f32 {
        match self {
            Self::Small => 0.84,
            Self::Medium => 1.0,
            Self::Large => 1.13,
        }
    }
}

/// Visual appearance of a bot creature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BotAppearance {
    #[serde(default)]
    pub color: BotColor,
    #[serde(default)]
    pub attire: BotAttire,
    #[serde(default)]
    pub eyes: BotEyes,
    #[serde(default)]
    pub hair: BotHair,
    #[serde(default)]
    pub mustache: BotMustache,
    #[serde(default)]
    pub size: BotSize,
}

impl Default for BotAppearance {
    fn default() -> Self {
        Self::naked_default()
    }
}

impl BotAppearance {
    /// The default look for every newly hatched bot: a naked creature.
    pub const fn naked_default() -> Self {
        Self {
            color: BotColor::Clay,
            attire: BotAttire::Naked,
            eyes: BotEyes::Dot,
            hair: BotHair::None,
            mustache: BotMustache::None,
            size: BotSize::Medium,
        }
    }

    /// Dr. Keelee's signature look: doctor attire + Einstein hair & mustache + lab specs.
    pub const fn dr_keelee_default() -> Self {
        Self {
            color: BotColor::Mint,
            attire: BotAttire::Doctor,
            eyes: BotEyes::Specs,
            hair: BotHair::Einstein,
            mustache: BotMustache::Einstein,
            size: BotSize::Medium,
        }
    }
}

/// One bot entry persisted in `{data_dir}/bots.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bot {
    pub id: String,
    #[serde(default)]
    pub builtin: bool,
    pub name: String,
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub anti_jobs: Vec<String>,
    /// The bot's continuous 1:1 DM chat id in Keel's registry.
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub appearance: BotAppearance,
    /// Optional custom avatar filename under `{data_dir}/bots/{id}/avatar/` (PNG/JPEG/WebP/GIF).
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub created_at: u64,
}

impl Bot {
    /// Whether this is the built-in Dr. Keelee bot creator.
    pub fn is_creator(&self) -> bool {
        self.builtin && self.id == DR_KEELEE_ID
    }

    /// Built-in Dr. Keelee seed entry.
    pub fn dr_keelee() -> Self {
        Self {
            id: DR_KEELEE_ID.to_string(),
            builtin: true,
            name: DR_KEELEE_NAME.to_string(),
            tagline: DR_KEELEE_TAGLINE.to_string(),
            system_prompt: String::new(),
            anti_jobs: vec![
                "never build bloated do-everything bots".to_string(),
                "never skip anti-jobs or voice definition".to_string(),
            ],
            chat_id: None,
            appearance: BotAppearance::dr_keelee_default(),
            avatar: None,
            created_at: 0,
        }
    }

    /// Effective host system prompt for a created bot (combines identity, prompt, and anti-jobs).
    pub fn effective_system_prompt(&self) -> String {
        let mut out = format!("You are {}, a specialized Keel bot.", self.name.trim());
        if !self.tagline.trim().is_empty() {
            out.push_str(&format!("\nRole: {}", self.tagline.trim()));
        }
        if !self.system_prompt.trim().is_empty() {
            out.push_str("\n\n");
            out.push_str(self.system_prompt.trim());
        }
        let anti: Vec<&str> = self
            .anti_jobs
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !anti.is_empty() {
            out.push_str("\n\n## Anti-jobs (never do these)\n");
            for rule in anti {
                out.push_str("- ");
                out.push_str(rule);
                out.push('\n');
            }
        }
        out
    }
}

/// Complete bots registry stored in `{data_dir}/bots.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotsStore {
    #[serde(default)]
    pub bots: Vec<Bot>,
}

impl Default for BotsStore {
    fn default() -> Self {
        let mut store = Self { bots: Vec::new() };
        store.ensure_dr_keelee();
        store
    }
}

impl BotsStore {
    /// Parse JSON from disk, always guaranteeing Dr. Keelee exists and is pinned first.
    pub fn parse(text: &str) -> Self {
        let mut store: Self = serde_json::from_str(text).unwrap_or_default();
        store.ensure_dr_keelee();
        store
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    /// Guarantees the built-in Dr. Keelee bot exists and is at index 0.
    pub fn ensure_dr_keelee(&mut self) {
        if let Some(pos) = self.bots.iter().position(|b| b.id == DR_KEELEE_ID) {
            self.bots[pos].builtin = true;
            if pos != 0 {
                let dr = self.bots.remove(pos);
                self.bots.insert(0, dr);
            }
        } else {
            self.bots.insert(0, Bot::dr_keelee());
        }
    }

    pub fn by_id(&self, id: &str) -> Option<&Bot> {
        self.bots.iter().find(|b| b.id == id)
    }

    pub fn by_id_mut(&mut self, id: &str) -> Option<&mut Bot> {
        self.bots.iter_mut().find(|b| b.id == id)
    }

    pub fn by_chat_id(&self, chat_id: &str) -> Option<&Bot> {
        self.bots
            .iter()
            .find(|b| b.chat_id.as_deref() == Some(chat_id))
    }

    pub fn is_bot_chat(&self, chat_id: &str) -> bool {
        self.by_chat_id(chat_id).is_some()
    }

    /// All chat ids owned by bots (used to keep bot DMs out of regular Spaces/Chats).
    pub fn chat_ids(&self) -> impl Iterator<Item = &str> {
        self.bots.iter().filter_map(|b| b.chat_id.as_deref())
    }
}

/// The first bot mentioned by `@Name` in `text`.
///
/// Matching is case-insensitive, requires an `@` boundary before the name and
/// a word boundary after it, and prefers the longest name at that position
/// (`@Code Scout` beats a bot called `Code`). Mentions inside Markdown code
/// spans or fenced blocks are ignored, so backticked examples do not route a
/// turn.
pub fn mentioned_bot<'a, I>(text: &str, bots: I) -> Option<&'a Bot>
where
    I: IntoIterator<Item = &'a Bot>,
{
    mentioned_bots(text, bots)
        .into_iter()
        .next()
        .map(|(_, bot)| bot)
}

/// Every bot mentioned by `@Name` in `text`, in text order.
///
/// Each entry carries the byte range of the mention (including its `@`) so a
/// transcript can draw a chip over exactly that slice. Matching follows
/// [`mentioned_bot`]: case-insensitive, boundary-checked, longest name first,
/// and blind to Markdown code.
pub fn mentioned_bots<'a, I>(text: &str, bots: I) -> Vec<(std::ops::Range<usize>, &'a Bot)>
where
    I: IntoIterator<Item = &'a Bot>,
{
    let bots: Vec<&Bot> = bots
        .into_iter()
        .filter(|bot| !bot.name.trim().is_empty())
        .collect();
    if bots.is_empty() || !text.contains('@') {
        return Vec::new();
    }
    let code = code_ranges(text);
    let mut found = Vec::new();
    let mut covered_until = 0;
    for (at, _) in text.char_indices().filter(|(_, ch)| *ch == '@') {
        if at < covered_until || code.iter().any(|range| range.contains(&at)) {
            continue;
        }
        if let Some(prev) = text[..at].chars().next_back()
            && (prev.is_alphanumeric() || prev == '_' || prev == '@')
        {
            continue;
        }
        let after = at + 1;
        let mut best: Option<(&Bot, usize)> = None;
        for bot in &bots {
            let name = bot.name.trim();
            let Some(candidate) = text.get(after..after + name.len()) else {
                continue;
            };
            if !candidate.to_lowercase().eq(&name.to_lowercase()) {
                continue;
            }
            let end = after + name.len();
            let boundary = text[end..]
                .chars()
                .next()
                .is_none_or(|ch| !ch.is_alphanumeric() && ch != '_');
            if boundary && best.is_none_or(|(b, _)| b.name.trim().len() < name.len()) {
                best = Some((bot, end));
            }
        }
        if let Some((bot, end)) = best {
            found.push((at..end, bot));
            covered_until = end;
        }
    }
    found
}

/// Bots addressed at the start of a shared-chat prompt. A mention in the
/// body ("say hi to @Scout") is a reference for the recipient to interpret.
pub fn addressed_bots<'a, 'text, I>(
    text: &'text str,
    bots: I,
) -> impl Iterator<Item = &'a Bot> + use<'a, 'text, I>
where
    I: IntoIterator<Item = &'a Bot>,
{
    let text = crate::command::split_reply(text).map_or(text, |(_, _, body)| body);
    let mut end = 0;
    mentioned_bots(text, bots)
        .into_iter()
        .take_while(move |(range, _)| {
            let between = text[end..range.start].trim();
            let addressed = if end == 0 {
                between.is_empty()
            } else {
                matches!(between, "" | "," | "&" | "and" | ", and")
            };
            end = range.end;
            addressed
        })
        .map(|(_, bot)| bot)
}

/// A shared-chat bot can use this as its entire answer to pass on a turn.
pub const BOT_NO_REPLY: &str = "<no_reply/>";

/// Whether a human message explicitly asks for created bots: it tags one
/// with `@Name`, or asks to bring in, add, ask, use ... a bot or the bot
/// team ("bring in the research bot", "ask the bots", "pakai bot"). Bots
/// join a chat only on such an ask; the main agent never recruits them on
/// its own (parallel work goes to fresh subagents instead). Words inside
/// Markdown code don't count.
pub fn asks_for_bots<'a, I>(text: &str, bots: I) -> bool
where
    I: IntoIterator<Item = &'a Bot>,
{
    let text = crate::command::split_reply(text).map_or(text, |(_, _, body)| body);
    let bots: Vec<&Bot> = bots.into_iter().collect();
    if !mentioned_bots(text, bots.iter().copied()).is_empty() {
        return true;
    }
    let code = code_ranges(text);
    let plain: String = text
        .char_indices()
        .map(|(at, ch)| {
            if code.iter().any(|range| range.contains(&at)) {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let lower = plain.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let phrase = |a: &str, b: &str| words.windows(2).any(|w| w[0] == a && w[1] == b);
    if phrase("bot", "team") || phrase("bots", "team") || phrase("tim", "bot") {
        return true;
    }
    const NOUNS: &[&str] = &["bot", "bots", "teammate", "teammates"];
    // A created bot named in plain words counts too ("say hi to rivet").
    let names: Vec<Vec<String>> = bots
        .iter()
        .map(|bot| {
            bot.name
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|name| !name.is_empty())
        .collect();
    let names_at = |ix: usize| {
        names.iter().any(|name| {
            words.len() >= ix + name.len()
                && name.iter().zip(&words[ix..]).all(|(a, b)| a == b)
        })
    };
    const VERBS: &[&str] = &[
        "bring", "add", "ask", "invite", "call", "involve", "include", "use", "get", "loop",
        "pull", "summon", "recruit", "consult", "ping", "tag", "have", "let", "delegate", "hand",
        // Indonesian
        "pakai", "gunakan", "panggil", "tanya", "tanyakan", "ajak", "suruh", "minta", "libatkan",
        "tambah", "tambahkan", "undang", "say", "tell", "greet",
    ];
    words.iter().enumerate().any(|(ix, word)| {
        (NOUNS.contains(word) || names_at(ix))
            && words[ix.saturating_sub(6)..ix]
                .iter()
                .any(|verb| VERBS.contains(verb))
    })
}

/// Byte ranges covered by fenced code blocks and inline code spans.
fn code_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < text.len() {
        if line_start {
            let line_end = text[i..].find('\n').map(|n| i + n).unwrap_or(text.len());
            let trimmed = text[i..line_end].trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                let marker = &trimmed[..3];
                let mut j = line_end;
                if j < text.len() {
                    j += 1;
                }
                let mut end = text.len();
                while j < text.len() {
                    let next = text[j..].find('\n').map(|n| j + n).unwrap_or(text.len());
                    if text[j..next].trim_start().starts_with(marker) {
                        end = next;
                        break;
                    }
                    j = next;
                    if j < text.len() {
                        j += 1;
                    }
                }
                ranges.push(i..end);
                i = end;
                if i < text.len() && bytes[i] == b'\n' {
                    i += 1;
                }
                line_start = true;
                continue;
            }
            line_start = false;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        if ch == '`' {
            let run = text[i..].chars().take_while(|ch| *ch == '`').count();
            let marker_end = i + run;
            let marker = &text[i..marker_end];
            let mut j = marker_end;
            let mut end = text.len();
            while j < text.len() {
                if text[j..].starts_with(marker) {
                    end = j + marker.len();
                    break;
                }
                j += text[j..].chars().next().map_or(1, char::len_utf8);
            }
            ranges.push(i..end);
            i = end;
            line_start = i > 0 && bytes[i - 1] == b'\n';
            continue;
        }
        if ch == '\n' {
            line_start = true;
        }
        i += ch.len_utf8();
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_store_always_has_dr_keelee_first() {
        let store = BotsStore::default();
        assert_eq!(store.bots.len(), 1);
        let dr = &store.bots[0];
        assert_eq!(dr.id, DR_KEELEE_ID);
        assert_eq!(dr.name, DR_KEELEE_NAME);
        assert!(dr.is_creator());
        assert_eq!(dr.appearance.attire, BotAttire::Doctor);
        assert_eq!(dr.appearance.hair, BotHair::Einstein);
        assert_eq!(dr.appearance.mustache, BotMustache::Einstein);
    }

    #[test]
    fn newly_hatched_bot_defaults_to_naked_creature() {
        let look = BotAppearance::naked_default();
        assert_eq!(look.attire, BotAttire::Naked);
        assert_eq!(look.hair, BotHair::None);
        assert_eq!(look.mustache, BotMustache::None);
        assert_eq!(look.eyes, BotEyes::Dot);
        assert_eq!(look.size, BotSize::Medium);
    }

    #[test]
    fn parse_repairs_missing_or_reordered_dr_keelee() {
        let raw = r#"{"bots":[{"id":"scout","name":"Scout"}]}"#;
        let store = BotsStore::parse(raw);
        assert_eq!(store.bots.len(), 2);
        assert_eq!(store.bots[0].id, DR_KEELEE_ID);
        assert_eq!(store.bots[1].id, "scout");
        assert_eq!(store.bots[1].appearance, BotAppearance::naked_default());
    }

    #[test]
    fn bots_join_only_on_an_explicit_ask() {
        let team = [named("rivet", "Rivet"), named("scout", "Code Scout")];
        let asks = |text: &str| asks_for_bots(text, team.iter());
        // Tags and plain requests.
        assert!(asks("@Rivet find the bug"));
        assert!(asks("can you bring in the bots for this"));
        assert!(asks("ask a bot to review it"));
        assert!(asks("use the bot team"));
        assert!(asks("say hi to rivet"));
        assert!(asks("tell code scout to map the crate"));
        assert!(asks("tolong panggil bot buat cek ini"));
        // Parallel work alone, or a bot named in passing, is not an ask.
        assert!(!asks("fix these three files in parallel"));
        assert!(!asks("refactor the login flow and run the tests"));
        assert!(!asks("rivet the panels together"));
        assert!(!asks("the bot detection is broken"));
        // Code doesn't count.
        assert!(!asks("why does `ask the bots` appear in the log"));
        assert!(!asks("```\n@Rivet\n```"));
    }

    fn named(id: &str, name: &str) -> Bot {
        Bot {
            id: id.to_string(),
            builtin: false,
            name: name.to_string(),
            tagline: String::new(),
            system_prompt: String::new(),
            anti_jobs: Vec::new(),
            chat_id: None,
            appearance: BotAppearance::naked_default(),
            avatar: None,
            created_at: 0,
        }
    }

    #[test]
    fn mentions_match_case_and_the_longest_name() {
        let code = named("code", "Code");
        let scout = named("scout", "Code Scout");
        let rivet = named("rivet", "Rivet");
        let bots = [&code, &scout, &rivet];

        assert_eq!(
            mentioned_bot("yo @rivet hi", bots).map(|bot| bot.id.as_str()),
            Some("rivet")
        );
        assert_eq!(
            mentioned_bot("@Code Scout!", bots).map(|bot| bot.id.as_str()),
            Some("scout")
        );
        assert_eq!(
            mentioned_bot("please ping @RIVET.", bots).map(|bot| bot.id.as_str()),
            Some("rivet")
        );
        assert_eq!(mentioned_bot("email foo@Rivet", bots), None);
        assert_eq!(mentioned_bot("@Rivetx", bots), None);
        assert_eq!(mentioned_bot("@Scout", bots), None);
    }

    #[test]
    fn mentions_list_every_name_with_its_range() {
        let rivet = named("rivet", "Rivet");
        let scout = named("scout", "Code Scout");
        let bots = [&rivet, &scout];

        let text = "ask @rivet, then @Code Scout and @Rivet again";
        let found = mentioned_bots(text, bots);
        let ids: Vec<_> = found.iter().map(|(_, bot)| bot.id.as_str()).collect();
        assert_eq!(ids, ["rivet", "scout", "rivet"]);
        assert_eq!(&text[found[0].0.clone()], "@rivet");
        assert_eq!(&text[found[1].0.clone()], "@Code Scout");
        assert_eq!(&text[found[2].0.clone()], "@Rivet");

        assert!(mentioned_bots("`@Rivet` and @Rivet", bots).len() == 1);
        assert!(mentioned_bots("email foo@Rivet", bots).is_empty());
    }

    #[test]
    fn only_leading_mentions_address_bots() {
        let scout = named("scout", "Scout");
        let rivet = named("rivet", "Rivet");
        let recipients = |text: &str| {
            addressed_bots(text, [&scout, &rivet])
                .map(|bot| bot.id.as_str())
                .collect::<Vec<_>>()
        };
        assert!(recipients("can you say hi to @Scout").is_empty());
        assert!(recipients("ask @Scout and @Rivet to review").is_empty());
        assert_eq!(recipients(" @Scout, say hi to @Rivet"), ["scout"]);
        assert_eq!(recipients("@Scout and @Rivet, say hi"), ["scout", "rivet"]);
    }

    #[test]
    fn quoted_reply_routes_using_only_the_new_text() {
        let scout = named("scout", "Scout");
        let rivet = named("rivet", "Rivet");
        let quote = "> Replying to Main agent\n>\n> Ask @Scout to check this.";
        let follow_up = format!("{quote}\n\nWhat did you find?");
        assert!(!asks_for_bots(&follow_up, [&scout, &rivet]));
        let to_bots = format!("{quote}\n\n@Scout @Rivet what did you find?");
        let ids: Vec<_> = addressed_bots(&to_bots, [&scout, &rivet])
            .map(|bot| bot.id.as_str())
            .collect();
        assert_eq!(ids, ["scout", "rivet"]);
    }

    #[test]
    fn mentions_inside_code_are_ignored() {
        let rivet = named("rivet", "Rivet");
        let scout = named("scout", "Code Scout");
        let bots = [&rivet, &scout];

        assert_eq!(mentioned_bot("`@Rivet` is an example", bots), None);
        assert_eq!(
            mentioned_bot("```text\n@Rivet\n```\nnow @Rivet", bots).map(|b| b.id.as_str()),
            Some("rivet")
        );
        assert_eq!(
            mentioned_bot("`@Rivet` then @Code Scout", bots).map(|b| b.id.as_str()),
            Some("scout")
        );
        assert_eq!(mentioned_bot("`unclosed @Rivet", bots), None);
    }
}
