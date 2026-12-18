//! Persistent teammate registry and ink portraits.
//!
//! Keel always ships with one built-in bot, **Dr. Keelee** (`dr-keelee`), who is the
//! sole creator of new bots. Each teammate has a customizable ink portrait.

use serde::{Deserialize, Serialize};

/// File name under Keel's data directory.
pub const FILE: &str = "bots.json";

/// Built-in creator bot id. Always exists and cannot be deleted.
pub const DR_KEELEE_ID: &str = "dr-keelee";

/// Default display name for the built-in creator bot.
pub const DR_KEELEE_NAME: &str = "Dr. Keelee";

/// Default tagline for Dr. Keelee.
pub const DR_KEELEE_TAGLINE: &str = "Team architect & lab director";

const LEGACY_DR_KEELEE_TAGLINE: &str = "Bot architect & lab director";
const DR_KEELEE_TEAM_RULE: &str = "never create a teammate with an unfocused role";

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

/// Messaging accent and studio backdrop color.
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

    pub fn accent_rgba(self) -> u32 {
        match self {
            Self::Clay => 0xC98862FF,
            Self::Coral => 0xE05E4BFF,
            Self::Amber => 0xD98E24FF,
            Self::Sage => 0x4E945BFF,
            Self::Mint => 0x2F9E8BFF,
            Self::Sky => 0x3482E0FF,
            Self::Indigo => 0x5B5FE0FF,
            Self::Plum => 0x9C57C4FF,
        }
    }
}

macro_rules! ink_options {
    ($name:ident { $default:ident => $default_label:literal $(, $variant:ident => $label:literal)* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            #[default]
            $default,
            $($variant,)*
        }

        impl $name {
            pub const ALL: &'static [Self] = &[Self::$default, $(Self::$variant,)*];

            pub const fn label(self) -> &'static str {
                match self {
                    Self::$default => $default_label,
                    $(Self::$variant => $label,)*
                }
            }
        }
    };
}

ink_options!(InkFace { Round => "Round", Square => "Square", Tapered => "Tapered", Oval => "Oval" });
ink_options!(InkHair { Coils => "Coils", Sweep => "Sweep", Crop => "Crop", Bob => "Bob", Waves => "Waves", Bun => "Bun", Pixie => "Pixie" });
ink_options!(InkEyes { Focused => "Focused", Open => "Open", Relaxed => "Relaxed" });
ink_options!(InkGlasses { None => "None", Round => "Round", Square => "Square" });
ink_options!(InkBeard { None => "None", Short => "Short", Full => "Full" });
ink_options!(InkNose { Angle => "Angular", Soft => "Soft", Small => "Small" });
ink_options!(InkMouth { Neutral => "Neutral", QuietSmile => "Quiet smile", WarmSmile => "Warm smile" });
ink_options!(InkCollar { Crew => "Crew", Point => "Point", Lapel => "Lapel" });
ink_options!(InkTone { Porcelain => "Porcelain", Beige => "Beige", Umber => "Umber" });

/// Independently selectable parts of an Ink portrait. A partial object can
/// opt into the defaults; unknown parts or variants are rejected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InkPortrait {
    pub face: InkFace,
    pub hair: InkHair,
    pub eyes: InkEyes,
    pub glasses: InkGlasses,
    pub beard: InkBeard,
    pub nose: InkNose,
    pub mouth: InkMouth,
    pub collar: InkCollar,
    pub tone: InkTone,
}

/// The built-in creator's signature Ink portrait.
pub const DR_KEELEE_PORTRAIT: InkPortrait = InkPortrait {
    face: InkFace::Tapered,
    hair: InkHair::Pixie,
    eyes: InkEyes::Relaxed,
    glasses: InkGlasses::Round,
    beard: InkBeard::Short,
    nose: InkNose::Soft,
    mouth: InkMouth::QuietSmile,
    collar: InkCollar::Lapel,
    tone: InkTone::Porcelain,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct BotAppearance {
    pub color: BotColor,
    #[serde(deserialize_with = "read_portrait")]
    pub portrait: InkPortrait,
}

fn read_portrait<'de, D: serde::Deserializer<'de>>(d: D) -> Result<InkPortrait, D::Error> {
    Ok(Option::<InkPortrait>::deserialize(d)?.unwrap_or_default())
}

impl BotAppearance {
    pub const fn dr_keelee_default() -> Self {
        Self {
            color: BotColor::Mint,
            portrait: DR_KEELEE_PORTRAIT,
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
                DR_KEELEE_TEAM_RULE.to_string(),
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
        let mut out = format!("You are {}, a specialized Keel teammate.", self.name.trim());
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
    /// Match the same trimmed, case-insensitive names as chat mentions.
    pub fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        let key = name.trim().to_lowercase();
        self.bots.iter().any(|bot| {
            Some(bot.id.as_str()) != except && bot.name.trim().to_lowercase() == key
        })
    }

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
            let dr = &mut self.bots[pos];
            dr.builtin = true;
            // Only the reserved creator entry adopts the built-in portrait.
            dr.appearance.portrait = DR_KEELEE_PORTRAIT;
            if dr.tagline == LEGACY_DR_KEELEE_TAGLINE {
                dr.tagline = DR_KEELEE_TAGLINE.into();
            }
            for rule in &mut dr.anti_jobs {
                if rule == "never build bloated do-everything bots" {
                    *rule = DR_KEELEE_TEAM_RULE.into();
                }
            }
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
    if explicit_team_request(&plain) {
        return true;
    }
    let lower = plain.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let phrase = |a: &str, b: &str| words.windows(2).any(|w| w[0] == a && w[1] == b);
    if phrase("bot", "team") || phrase("bots", "team") || phrase("tim", "bot") {
        return true;
    }
    const NOUNS: &[&str] = &["bot", "bots"];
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

/// Recognize an instruction aimed at Keel's Team, not a generic reference to
/// a team. Keep the spelling of the product label "Team" to distinguish it
/// from "the team"; explicit possessives and "Keel team" also qualify.
fn explicit_team_request(text: &str) -> bool {
    let words: Vec<_> = text
        .split_whitespace()
        .map(|word| word.trim_matches([',', '.', '?', '!', ':', ';', '…']))
        .filter(|word| !word.is_empty())
        .take(16)
        .collect();
    let is = |word: &str, term: &str| word.eq_ignore_ascii_case(term);
    let any = |word: &str, terms: &[&str]| terms.iter().any(|term| is(word, term));
    let mut words = words.as_slice();
    if let [please, tail @ ..] = words
        && is(please, "please")
    {
        words = tail;
    }
    if let [question, you, tail @ ..] = words
        && any(question, &["can", "could", "would", "will"])
        && is(you, "you")
    {
        words = tail;
    }
    if let [please, tail @ ..] = words
        && is(please, "please")
    {
        words = tail;
    }
    let [verb, tail @ ..] = words else {
        return false;
    };
    let mut tail = tail;
    if !any(
        verb,
        &[
            "ask", "bring", "call", "consult", "have", "include", "invite", "involve", "let",
            "loop", "ping", "summon", "tag", "use",
        ],
    ) {
        return false;
    }
    if let [inside, rest @ ..] = tail
        && is(inside, "in")
        && any(verb, &["bring", "call", "loop"])
    {
        tail = rest;
    }

    let remaining = match tail {
        [whose, keel, team, rest @ ..]
            if any(whose, &["the", "my", "our", "your"])
                && is(keel, "keel")
                && is(team, "team") => rest,
        [keel, team, rest @ ..] if is(keel, "keel") && is(team, "team") => rest,
        [whose, team, rest @ ..]
            if (any(whose, &["my", "our", "your"]) && is(team, "team"))
                || (is(whose, "the") && *team == "Team") => rest,
        [whose, person, rest @ ..]
            if any(whose, &["a", "the", "my", "our", "your"])
                && any(person, &["teammate", "teammates"]) => rest,
        [people, rest @ ..] if is(people, "teammates") => rest,
        _ => return false,
    };

    if let [next, ..] = remaining
        && any(next, &["not", "never"])
    {
        return false;
    }
    // A bare "have the Team" isn't a request. Reject common status-question
    // continuations as well ("Have the Team already finished?").
    !any(verb, &["have", "let"])
        || remaining.first().is_some_and(|next| {
            !any(
                next,
                &[
                    "already", "been", "begun", "completed", "done", "ever", "finished", "had",
                    "received", "started", "yet",
                ],
            )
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
    fn ink_portrait_round_trips() {
        let portrait = InkPortrait {
            face: InkFace::Square,
            hair: InkHair::Sweep,
            eyes: InkEyes::Open,
            glasses: InkGlasses::Round,
            beard: InkBeard::Short,
            nose: InkNose::Soft,
            mouth: InkMouth::QuietSmile,
            collar: InkCollar::Lapel,
            tone: InkTone::Umber,
        };
        let ink = BotAppearance { portrait, ..Default::default() };
        let json = serde_json::to_value(ink).unwrap();
        assert_eq!(json["portrait"]["mouth"], "quiet_smile");
        assert_eq!(json["portrait"]["tone"], "umber");
        assert_eq!(serde_json::from_value::<BotAppearance>(json).unwrap(), ink);
    }

    #[test]
    fn ink_portrait_rejects_unknown_parts_and_variants() {
        let portrait = serde_json::from_str::<InkPortrait>(r#"{"eyes":"relaxed"}"#).unwrap();
        assert_eq!(portrait.eyes, InkEyes::Relaxed);
        assert_eq!(portrait, InkPortrait { eyes: InkEyes::Relaxed, ..InkPortrait::default() });
        for invalid in [r#"{"ears":"tiny"}"#, r#"{"face":"star"}"#, r#""round""#] {
            assert!(serde_json::from_str::<InkPortrait>(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn default_store_always_has_dr_keelee_first() {
        let store = BotsStore::default();
        assert_eq!(store.bots.len(), 1);
        let dr = &store.bots[0];
        assert_eq!(dr.id, DR_KEELEE_ID);
        assert_eq!(dr.name, DR_KEELEE_NAME);
        assert!(dr.is_creator());
        assert_eq!(dr.appearance.portrait, DR_KEELEE_PORTRAIT);
    }

    #[test]
    fn parse_updates_only_the_creator_portrait() {
        let mut creator = Bot::dr_keelee();
        creator.tagline = "Custom team guide".into();
        creator.system_prompt = "Custom operating notes".into();
        creator.anti_jobs = vec!["Preserve prior work".into()];
        creator.chat_id = Some("creator-dm".into());
        creator.avatar = Some("creator-avatar.png".into());
        creator.created_at = 123;
        creator.appearance.color = BotColor::Indigo;
        let mut expected = creator.clone();
        expected.appearance.portrait = DR_KEELEE_PORTRAIT;

        let mut custom = named("vale", "Vale");
        custom.avatar = Some("vale.png".into());
        custom.appearance.portrait.eyes = InkEyes::Relaxed;
        let scout = named("scout", "Scout");

        creator.appearance.portrait = InkPortrait::default();
        let saved = BotsStore {
            bots: vec![scout.clone(), creator.clone(), custom.clone()],
        };
        let parsed = BotsStore::parse(&saved.to_json());
        assert_eq!(
            parsed.bots,
            vec![expected.clone(), scout.clone(), custom.clone()]
        );
        assert_eq!(BotsStore::parse(&parsed.to_json()), parsed);
    }

    #[test]
    fn only_the_legacy_creator_seed_gets_updated_team_copy() {
        let mut saved_creator = Bot::dr_keelee();
        saved_creator.tagline = LEGACY_DR_KEELEE_TAGLINE.into();
        let mut teammate = named("scout", "Scout");
        teammate.tagline = LEGACY_DR_KEELEE_TAGLINE.into();
        let mut store = BotsStore {
            bots: vec![teammate, saved_creator],
        };
        store.ensure_dr_keelee();
        assert_eq!(store.bots[0].name, DR_KEELEE_NAME);
        assert_eq!(store.bots[0].tagline, DR_KEELEE_TAGLINE);
        assert_eq!(store.bots[1].tagline, LEGACY_DR_KEELEE_TAGLINE);
        store.bots[0].tagline = "Customized role".into();
        store.ensure_dr_keelee();
        assert_eq!(store.bots[0].tagline, "Customized role");
    }

    #[test]
    fn missing_and_null_portraits_become_ink_on_save() {
        for appearance in [r#"{"color":"sky","size":"large"}"#, r#"{"color":"sky","portrait":null}"#] {
            let mut bot = serde_json::to_value(named("scout", "Scout")).unwrap();
            bot["appearance"] = serde_json::from_str(appearance).unwrap();
            bot["avatar"] = "scout.png".into();
            bot["chat_id"] = "dm".into();
            let saved: Bot = serde_json::from_value(bot).unwrap();
            assert_eq!(saved.appearance.portrait, InkPortrait::default());
            let json = serde_json::to_value(saved).unwrap();
            assert_eq!(json["avatar"], "scout.png");
            assert_eq!(json["chat_id"], "dm");
            assert_eq!(json["appearance"], serde_json::json!({
                "color": "sky", "portrait": InkPortrait::default()
            }));
        }
    }

    #[test]
    fn parse_repairs_missing_or_reordered_dr_keelee() {
        let raw = r#"{"bots":[{"id":"scout","name":"Scout"}]}"#;
        let store = BotsStore::parse(raw);
        assert_eq!(store.bots.len(), 2);
        assert_eq!(store.bots[0].id, DR_KEELEE_ID);
        assert_eq!(store.bots[1].id, "scout");
        assert_eq!(store.bots[1].appearance, BotAppearance::default());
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

    #[test]
    fn team_label_requires_an_explicit_request() {
        let team = [named("scout", "Code Scout")];
        let asks = |text: &str| asks_for_bots(text, team.iter());
        for request in [
            "Ask a teammate to review it",
            "Bring in my team",
            "Have the Team inspect this",
            "Could you please invite the Keel team?",
            "Please loop in our team.",
            "Ask a bot to review it",
        ] {
            assert!(asks(request), "{request}");
        }
        for non_request in [
            "The team finished a review",
            "Have the team review this",
            "Can you ask the infrastructure team to check?",
            "How does 'ask a teammate' work?",
            "For example: have the Team review it.",
            "\"Have the Team review it\"",
            "Don't bring in my team",
            "Have the Team already finished?",
            "Why does `Ask a teammate` appear in the log?",
            "```text\nBring in my team\n```",
        ] {
            assert!(!asks(non_request), "{non_request}");
        }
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
            appearance: BotAppearance::default(),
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
