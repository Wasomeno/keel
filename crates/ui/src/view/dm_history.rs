//! Conversation-owned Find and Shared. Search never indexes raw tool payloads.
use super::{KeelWindow, drag_region, icon_button};
use super::tooltip::TooltipExt;
use crate::{
    files::FileKind,
    hover_fade::HoverFadeExt,
    icons::Icon,
    markdown::TranscriptBlock as Block,
    style::{KeelStyled, c, elevation_control, zpx},
    transcript::TranscriptRowItem,
};
use gpui::{
    AnyElement, ClickEvent, Context, Entity, IntoElement, Subscription, Window, div, prelude::*,
};
use gpui_base::input::{InputEvent, InputState};
use keel_proto::DisplayStatus;
use keel_proto::bots::Bot;
use keel_theme::Tokens;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) struct History {
    owner: String,
    assets: bool,
    input: Entity<InputState>,
    _events: Subscription,
    revision: Option<u64>,
    query: String,
    hits: Vec<Hit>,
    selected: Option<String>,
    expanded: bool,
    filter: Filter,
    recent_scroll: gpui::ScrollHandle,
    filter_tabs: [SharedTab; 5],
    filter_motion: Option<SharedFilterMotion>,
    nav_gen: u64,
    nav_motion: Option<(bool, Instant)>,
}

/// Card surface that lifts one clean tonal step above `t.window` in both
/// dark (`t.surface` on `#161618`) and light (`t.floating` on `#F6F5F3`).
pub(super) fn contact_card_bg(t: Tokens) -> gpui::Hsla {
    if super::controls::is_dark(t) {
        c(t.surface)
    } else {
        c(t.floating)
    }
}

pub(super) fn contact_card_border(t: Tokens) -> gpui::Hsla {
    c(t.border).opacity(if super::controls::is_dark(t) {
        0.65
    } else {
        0.85
    })
}

pub(super) fn contact_card_divider(t: Tokens) -> gpui::Hsla {
    c(t.border).opacity(if super::controls::is_dark(t) {
        0.42
    } else {
        0.55
    })
}

pub(super) fn contact_section_label(label: &'static str, t: Tokens) -> gpui::Div {
    div()
        .text_size(zpx(11.5))
        .line_height(zpx(15.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_muted))
        .child(label)
}

fn right_chevron(size: f32, color: gpui::Hsla) -> impl IntoElement {
    Icon::ChevronDown
        .el(zpx(size))
        .flex_none()
        .text_color(color)
        .with_transformation(gpui::Transformation::rotate(gpui::radians(
            crate::motion::chevron_radians(0.),
        )))
}

const SHARED_FILTER_PILL: Duration = Duration::from_millis(110);
const SHARED_FILTER_BODY: Duration = Duration::from_millis(125);

struct SharedTab {
    scroll: gpui::ScrollHandle,
    focus: gpui::FocusHandle,
    limit: usize,
}

#[derive(Clone, Copy)]
struct SharedFilterMotion {
    at: Instant,
    from_pills: [f32; 5],
    from_opacity: f32,
}

impl SharedFilterMotion {
    fn sample(self, now: Instant, selected: Filter) -> SharedFilterPaint {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f32();
        let to = selected.pills();
        let pill =
            crate::motion::ease_out_strong((elapsed / SHARED_FILTER_PILL.as_secs_f32()).min(1.));
        let body =
            crate::motion::ease_out_strong((elapsed / SHARED_FILTER_BODY.as_secs_f32()).min(1.));
        SharedFilterPaint {
            pills: std::array::from_fn(|i| {
                self.from_pills[i] + (to[i] - self.from_pills[i]) * pill
            }),
            opacity: self.from_opacity + (1. - self.from_opacity) * body,
            drop: 2. * (1. - body),
            moving: elapsed < SHARED_FILTER_BODY.as_secs_f32(),
        }
    }
}

struct SharedFilterPaint {
    pills: [f32; 5],
    opacity: f32,
    drop: f32,
    moving: bool,
}

impl SharedFilterPaint {
    fn settled(selected: Filter) -> Self {
        Self {
            pills: selected.pills(),
            opacity: 1.,
            drop: 0.,
            moving: false,
        }
    }
}

impl History {
    fn filter_paint(&self, now: Instant) -> SharedFilterPaint {
        self.filter_motion.map_or_else(
            || SharedFilterPaint::settled(self.filter),
            |m| m.sample(now, self.filter),
        )
    }

    fn select_filter(&mut self, next: Filter, now: Instant, animate: bool) {
        if next == self.filter {
            return;
        }
        let paint = self.filter_paint(now);
        self.filter_motion = animate.then_some(SharedFilterMotion {
            at: now,
            from_pills: paint.pills,
            // Incoming content is readable on its first frame. Only the latest
            // body mounts; rapidly choosing a category never creates ghost rows.
            from_opacity: (paint.opacity - 0.14).max(0.82),
        });
        self.filter = next;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Media,
    Models,
    Files,
    Links,
}
impl Filter {
    const ALL: [Self; 5] = [
        Self::All,
        Self::Media,
        Self::Models,
        Self::Files,
        Self::Links,
    ];

    fn ix(self) -> usize {
        match self {
            Self::All => 0,
            Self::Media => 1,
            Self::Models => 2,
            Self::Files => 3,
            Self::Links => 4,
        }
    }

    fn body_id(self) -> &'static str {
        match self {
            Self::All => "dm-shared-items-all",
            Self::Media => "dm-shared-items-media",
            Self::Models => "dm-shared-items-models",
            Self::Files => "dm-shared-items-files",
            Self::Links => "dm-shared-items-links",
        }
    }

    fn pills(self) -> [f32; 5] {
        let mut weights = [0.; 5];
        weights[self.ix()] = 1.;
        weights
    }

    fn from_nav_key(self, key: &str) -> Option<Self> {
        let i = self.ix();
        Some(match key {
            "left" => Self::ALL[(i + 4) % 5],
            "right" => Self::ALL[(i + 1) % 5],
            "home" => Self::All,
            "end" => Self::Links,
            _ => return None,
        })
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Media => "Media",
            Self::Models => "3D",
            Self::Files => "Files",
            Self::Links => "Links",
        }
    }
    fn icon(self) -> Icon {
        match self {
            Self::All => Icon::TableGrid,
            Self::Media => Icon::Image,
            Self::Models => Icon::ModelingOutline,
            Self::Files => Icon::FileText,
            Self::Links => Icon::Globe,
        }
    }
    fn empty_title(self) -> &'static str {
        match self {
            Self::All => "No shared artifacts yet",
            Self::Media => "No media yet",
            Self::Models => "No 3D models yet",
            Self::Files => "No files yet",
            Self::Links => "No links yet",
        }
    }
    fn empty_hint(self) -> &'static str {
        match self {
            Self::All => "Images, 3D models, files, and links shared here appear automatically.",
            Self::Media => "Photos, SVGs, galleries, and videos from this chat will appear here.",
            Self::Models => "Generated 3D scenes and saved revisions will appear here.",
            Self::Files => "Documents, code files, and design frames will appear here.",
            Self::Links => "Web links referenced in messages will appear here.",
        }
    }
    fn includes(self, asset: &Asset) -> bool {
        match self {
            Self::All => true,
            Self::Media => matches!(
                asset,
                Asset::Images(_) | Asset::Svg(_) | Asset::Video { .. }
            ),
            Self::Models => matches!(asset, Asset::Scene(_)),
            Self::Files => matches!(asset, Asset::File(_) | Asset::Frame(_)),
            Self::Links => matches!(asset, Asset::Link(_)),
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
enum Asset {
    Images(Vec<String>),
    Svg(String),
    Scene(String),
    Frame(String),
    File(String),
    Link(String),
    Video {
        path: String,
        poster: Option<String>,
    },
}
impl Asset {
    fn kind(&self) -> &'static str {
        match self {
            Self::Images(v) if v.len() > 1 => "Album",
            Self::Images(_) => "Image",
            Self::Svg(_) => "SVG",
            Self::Scene(_) => "3D preview",
            Self::Frame(_) => "Design frame",
            Self::File(_) => "File",
            Self::Link(_) => "Link",
            Self::Video { .. } => "Video",
        }
    }
    fn paths(&self) -> &[String] {
        match self {
            Self::Images(v) => v,
            Self::Link(v)
            | Self::File(v)
            | Self::Svg(v)
            | Self::Scene(v)
            | Self::Frame(v)
            | Self::Video { path: v, .. } => std::slice::from_ref(v),
        }
    }
}
#[derive(Clone)]
struct Hit {
    owner: Option<String>,
    row: String,
    message: String,
    label: String,
    kind: &'static str,
    asset: Option<Asset>,
}

fn excerpt(body: &str, query: &str) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    let lower = body.to_lowercase();
    let pos = lower.find(query)?;
    let start = lower[..pos].chars().count().saturating_sub(24);
    let snippet = body.chars().skip(start).take(160).collect::<String>();
    Some(format!(
        "{}{}",
        if start > 0 { "…" } else { "" },
        snippet.split_whitespace().collect::<Vec<_>>().join(" ")
    ))
}
fn filename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or(path)
}
fn file_asset(path: &str) -> Asset {
    match FileKind::of(Path::new(path)) {
        FileKind::Image => Asset::Images(vec![path.into()]),
        FileKind::Svg => Asset::Svg(path.into()),
        _ => Asset::File(path.into()),
    }
}
/// Search is restricted to what the conversation displays. A raw JSON dump
/// would inadvertently include private tool data and invisible file paths.
fn searchable(block: &Block) -> Option<String> {
    if let Some(copy) = crate::transcript::block_markdown(block) {
        if let Block::UserMessage { blocks, .. } = block {
            return Some(
                std::iter::once(copy)
                    .chain(
                        blocks
                            .iter()
                            .filter(|b| matches!(b, Block::Images { .. } | Block::Files { .. }))
                            .filter_map(searchable),
                    )
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        return Some(copy);
    }
    Some(match block {
        Block::Rich { spec, .. } => {
            let kind = spec["component"].as_str()?;
            if !matches!(
                kind,
                "model" | "video" | "chart" | "tests" | "steps" | "callout" | "compare"
            ) {
                return None;
            }
            let mut parts = vec![kind.to_string()];
            if let Some(title) = spec["title"].as_str() {
                parts.push(title.into());
            } else if matches!(kind, "model" | "video")
                && let Some(path) = spec["path"].as_str()
            {
                parts.push(filename(path).to_owned());
            }
            parts.join(" ")
        }
        Block::Choices { choices, .. } => choices.options.join(" "),
        Block::MrCard { card, .. } => format!("{} {}", card.snap.title, card.snap.state),
        Block::DesignFrames { tags, .. } => {
            tags.iter().map(|t| t.title()).collect::<Vec<_>>().join(" ")
        }
        Block::Files { items, .. } => items
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        Block::Images { items, .. } => items
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        Block::Document { document, .. } => filename(&document.path).into(),
        Block::FileChanges { card, .. } => card
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        Block::PlanCard { plan, .. } => format!(
            "{} {} {} {}",
            plan.title,
            plan.summary,
            plan.steps
                .iter()
                .map(|s| s.title.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            plan.footer
        ),
        _ => return None,
    })
}

fn web_url(raw: &str) -> Option<url::Url> {
    let u = url::Url::parse(raw).ok()?;
    (matches!(u.scheme(), "http" | "https")
        && u.host().is_some()
        && u.username().is_empty()
        && u.password().is_none()
        && !raw.chars().any(|c| c.is_control()))
    .then_some(u)
}
/// Accept only parsed hyperlink spans that are actually shown in a message.
fn visible_web_links<'a>(block: &'a Block, mut emit: impl FnMut(&'a str, &'a str)) {
    let mut spans = |text: &'a str, items: &'a [crate::markdown::InlineSpan]| {
        for span in items {
            if let Some(dest) = span.link.as_deref()
                && !span.style.code
                && span.frame_link.is_none()
                && let Some(label) = text
                    .get(span.range.clone())
                    .filter(|label| !label.trim().is_empty())
                && web_url(dest).is_some()
            {
                emit(dest, label);
            }
        }
    };
    match block {
        Block::Heading {
            content, spans: s, ..
        }
        | Block::Paragraph {
            content, spans: s, ..
        }
        | Block::Quote {
            content, spans: s, ..
        } => spans(content, s),
        Block::Table { header, rows, .. } => {
            for cell in header.iter().chain(rows.iter().flatten()) {
                spans(&cell.text, &cell.spans);
            }
        }
        Block::List { items, .. } => {
            for item in items {
                spans(&item.text, &item.spans);
            }
        }
        _ => {}
    }
}
fn collect(items: &[TranscriptRowItem], assets: bool, query: &str) -> Vec<Hit> {
    let mut out = Vec::new();
    for item in items.iter().rev().filter(|r| {
        r.leaving.is_none() && matches!(r.role.as_str(), "user" | "assistant" | "error")
    }) {
        let hit = |label: String, kind, asset| Hit {
            owner: None,
            row: item.row_id().into(),
            message: item.message_id.clone(),
            label,
            kind,
            asset,
        };
        if !assets {
            if !query.is_empty()
                && let Some(text) = searchable(&item.block)
                && let Some(label) = excerpt(&text, query)
            {
                out.push(hit(
                    label,
                    match item.role.as_str() {
                        "user" => "You",
                        "error" => "Error",
                        _ => "Teammate",
                    },
                    None,
                ));
            }
            continue;
        }
        let mut seen = std::collections::HashSet::new();
        let mut add = |asset: Asset, title: Option<&str>| {
            let paths = asset.paths();
            let Some(path) = paths.first().filter(|p| !p.is_empty()) else {
                return;
            };
            let kind = asset.kind();
            let label = if paths.len() > 1 {
                format!("{} images", paths.len())
            } else {
                title
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| filename(path))
                    .into()
            };
            if (query.is_empty()
                || label.to_lowercase().contains(query)
                || kind.to_lowercase().contains(query)
                || paths
                    .iter()
                    .any(|p| filename(p).to_lowercase().contains(query)))
                && seen.insert((kind, paths.to_vec()))
            {
                out.push(hit(label, kind, Some(asset)));
            }
        };
        let blocks = match &item.block {
            Block::UserMessage { blocks, .. } => blocks.as_slice(),
            b => std::slice::from_ref(b),
        };
        for b in blocks {
            visible_web_links(b, |dest, label| {
                add(Asset::Link(dest.to_owned()), Some(label))
            });
            match b {
                Block::Images { items, .. } => {
                    let paths = unique_paths(items.iter().filter_map(|im| im.path.as_deref()));
                    if paths.len() == 1 {
                        let name = items
                            .iter()
                            .find(|im| im.path.as_deref() == Some(paths[0].as_str()))
                            .map(|im| im.name.as_str());
                        let svg = matches!(FileKind::of(Path::new(&paths[0])), FileKind::Svg)
                            || name.is_some_and(|n| {
                                matches!(FileKind::of(Path::new(n)), FileKind::Svg)
                            });
                        if svg {
                            add(Asset::Svg(paths[0].clone()), name)
                        } else {
                            add(Asset::Images(paths), name)
                        }
                    } else if !paths.is_empty() {
                        add(Asset::Images(paths), None);
                    }
                }
                Block::DesignFrames { tags, .. } => {
                    for tag in tags {
                        add(Asset::Frame(tag.reference().id.to_string()), Some(&tag.title()));
                    }
                }
                Block::Paragraph { spans, .. } | Block::Heading { spans, .. } | Block::Quote { spans, .. } => {
                    for tag in spans.iter().filter_map(|s| s.frame_link.as_ref()) {
                        add(Asset::Frame(tag.reference().id.to_string()), Some(&tag.title()));
                    }
                }
                Block::Shots { paths, .. } => {
                    let paths = unique_paths(paths.iter().map(String::as_str));
                    if !paths.is_empty() {
                        add(Asset::Images(paths), None);
                    }
                }
                Block::Files { items, .. } => {
                    for f in items {
                        add(file_asset(&f.path), Some(&f.name));
                    }
                }
                Block::Document { document, .. } => add(file_asset(&document.path), None),
                Block::Rich { spec, .. } => {
                    if let Some(p) = spec["path"].as_str() {
                        match spec["component"].as_str() {
                            Some("model") => add(Asset::Scene(p.into()), spec["title"].as_str()),
                            Some("video") => add(
                                Asset::Video {
                                    path: p.into(),
                                    poster: spec["poster"].as_str().map(str::to_owned),
                                },
                                spec["title"].as_str(),
                            ),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}
fn unique_paths<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    paths
        .filter(|p| !p.is_empty() && seen.insert(*p))
        .map(str::to_owned)
        .collect()
}
fn is_svg_hit(hit: &Hit) -> bool {
    matches!(hit.asset, Some(Asset::Svg(_)))
        || matches!(FileKind::of(Path::new(&hit.label)), FileKind::Svg)
        || hit.asset.as_ref().is_some_and(|asset| {
            asset
                .paths()
                .iter()
                .any(|p| matches!(FileKind::of(Path::new(p)), FileKind::Svg))
        })
}

fn hit_matches_query(hit: &Hit, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    hit.label.to_lowercase().contains(query)
        || hit.kind.to_lowercase().contains(query)
        || hit.asset.as_ref().is_some_and(|asset| {
            asset
                .paths()
                .iter()
                .any(|p| filename(p).to_lowercase().contains(query))
        })
}

fn display_host(raw: &str) -> String {
    web_url(raw)
        .and_then(|u| {
            u.host_str()
                .map(|h| h.strip_prefix("www.").unwrap_or(h).to_owned())
        })
        .unwrap_or_else(|| "Link".into())
}

fn file_kind_visual(path_or_label: &str, is_frame: bool, t: Tokens) -> (Icon, gpui::Hsla) {
    if is_frame {
        return (Icon::DesignFramesOutline, c(t.info));
    }
    let ext = Path::new(path_or_label)
        .extension()
        .and_then(|v| v.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => (Icon::DocumentSheet, c(t.danger)),
        "csv" | "tsv" | "xls" | "xlsx" | "numbers" => (Icon::TableGrid, c(t.success)),
        "ppt" | "pptx" | "key" => (Icon::Presentation, c(t.warning)),
        "json" => (Icon::FileJson, c(t.warning)),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "sh" | "html" | "css" | "toml"
        | "yaml" | "yml" | "xml" | "sql" | "swift" | "c" | "cpp" | "h" => {
            (Icon::FileCode, c(t.info))
        }
        "md" | "txt" | "doc" | "docx" | "rtf" => (Icon::FileText, c(t.info)),
        _ => (Icon::File, c(t.text_muted)),
    }
}

fn file_meta_label(asset: &Asset, fallback_label: &str, date: &str) -> String {
    let kind_label = match asset {
        Asset::Frame(_) => "Design frame".to_string(),
        Asset::File(path) => Path::new(path)
            .extension()
            .and_then(|v| v.to_str())
            .or_else(|| Path::new(fallback_label).extension().and_then(|v| v.to_str()))
            .map(|v| v.to_ascii_uppercase())
            .unwrap_or_else(|| "File".to_string()),
        _ => asset.kind().to_string(),
    };
    if date == "Date unavailable" {
        kind_label
    } else {
        format!("{kind_label} · {date}")
    }
}

fn day_label(value: Option<i64>) -> String {
    if let Some(ts) = value.filter(|v| *v > 0) {
        #[cfg(unix)]
        {
            let secs = (if ts > 10_000_000_000 { ts / 1000 } else { ts }) as libc::time_t;
            // SAFETY: localtime_r writes only to the supplied valid tm.
            let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
            if !unsafe { libc::localtime_r(&secs, tm.as_mut_ptr()) }.is_null() {
                let t = unsafe { tm.assume_init() };
                let now_secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as libc::time_t)
                    .unwrap_or(0);
                let mut now_tm = std::mem::MaybeUninit::<libc::tm>::uninit();
                let current_year = if now_secs > 0
                    && !unsafe { libc::localtime_r(&now_secs, now_tm.as_mut_ptr()) }.is_null()
                {
                    let nt = unsafe { now_tm.assume_init() };
                    if t.tm_year == nt.tm_year && t.tm_yday == nt.tm_yday {
                        return "Today".into();
                    }
                    if (t.tm_year == nt.tm_year && t.tm_yday + 1 == nt.tm_yday)
                        || (t.tm_year + 1 == nt.tm_year
                            && nt.tm_yday == 0
                            && t.tm_mon == 11
                            && t.tm_mday == 31)
                    {
                        return "Yesterday".into();
                    }
                    Some(nt.tm_year)
                } else {
                    None
                };
                let months = [
                    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov",
                    "Dec",
                ];
                if let Some(m) = months.get(t.tm_mon as usize) {
                    if current_year == Some(t.tm_year) {
                        return format!("{m} {}", t.tm_mday);
                    }
                    return format!("{m} {}, {}", t.tm_mday, 1900 + t.tm_year);
                }
            }
        }
    }
    "Date unavailable".into()
}

impl KeelWindow {
    pub(super) fn toggle_dm_contact_info(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dm_shared_open() {
            self.close_dm_history(window, cx);
        } else {
            self.open_dm_history(true, window, cx);
        }
    }
    pub(super) fn dm_shared_open(&self) -> bool {
        self.dm_history
            .as_ref()
            .is_some_and(|h| h.assets && Some(&h.owner) == self.current_chat.as_ref())
    }
    pub(super) fn dm_find_open(&self) -> bool {
        self.dm_find_fx.shown()
            && self
                .dm_find
                .as_ref()
                .is_some_and(|h| Some(&h.owner) == self.current_chat.as_ref())
    }
    pub(super) fn dm_find_mounted(&self, now: Instant) -> bool {
        self.dm_find_fx.mounted(now)
            && self
                .dm_find
                .as_ref()
                .is_some_and(|h| Some(&h.owner) == self.current_chat.as_ref())
    }
    pub(super) fn open_dm_find(
        &mut self,
        animate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self
            .current_chat
            .clone()
            .filter(|id| Some(id) == self.state.active_tab.as_ref())
        else {
            return;
        };
        if self.current_dm_header_bot().is_none() {
            return;
        }
        self.bots.show_header_menu = false;
        let instant = !animate || self.reduced();
        let now = Instant::now();
        if let Some(h) = self.dm_find.as_ref().filter(|h| h.owner == owner) {
            let input = h.input.clone();
            if !self.dm_find_fx.shown() {
                self.dm_find_gen = self.dm_find_gen.wrapping_add(1);
                self.dm_find_fx.set(true, now, instant);
            }
            input.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in conversation"));
        let events = cx.subscribe_in(
            &input,
            window,
            |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    if let Some(h) = this.dm_find.as_mut() {
                        h.revision = None;
                        h.selected = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } if this.dm_find_open() => {
                    this.dm_find_step(if *shift { -1 } else { 1 }, window, cx)
                }
                _ => {}
            },
        );
        self.dm_find_gen = self.dm_find_gen.wrapping_add(1);
        self.dm_find = Some(History {
            owner,
            assets: false,
            input: input.clone(),
            _events: events,
            revision: None,
            query: String::new(),
            hits: vec![],
            selected: None,
            expanded: false,
            filter: Filter::All,
            recent_scroll: gpui::ScrollHandle::new(),
            filter_tabs: std::array::from_fn(|_| SharedTab {
                scroll: gpui::ScrollHandle::new(),
                focus: cx.focus_handle(),
                limit: 40,
            }),
            filter_motion: None,
            nav_gen: 0,
            nav_motion: None,
        });
        self.dm_find_fx.set(true, now, instant);
        input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }
    pub(super) fn close_dm_find(
        &mut self,
        animate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dm_find.is_none() {
            return;
        }
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        let instant = !animate || self.reduced();
        if instant {
            self.dm_find = None;
            self.dm_find_fx.cut();
            cx.notify();
            return;
        }
        if !self.dm_find_fx.shown() {
            return;
        }
        let find_gen = self.dm_find_gen;
        self.dm_find_fx.set(false, Instant::now(), false);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::FIND_OUT + Duration::from_millis(30))
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.dm_find_fx.shown() && this.dm_find_gen == find_gen {
                    this.dm_find = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn open_dm_history(
        &mut self,
        assets: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !assets {
            self.open_dm_find(true, window, cx);
            return;
        }
        let Some(owner) = self
            .current_chat
            .clone()
            .filter(|id| Some(id) == self.state.active_tab.as_ref())
        else {
            return;
        };
        if self.current_dm_header_bot().is_none() {
            return;
        }
        self.bots.show_header_menu = false;
        if self.right_panel_open() {
            self.close_right_panel(window, cx);
        }
        if let Some(bot_id) = self.current_dm_header_bot().map(|b| b.id.clone()) {
            self.ensure_contact_info_notes(&bot_id, cx);
        }
        if self
            .dm_history
            .as_ref()
            .is_some_and(|h| h.assets && h.owner == owner)
        {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter shared items…"));
        let events = cx.subscribe_in(&input, window, |this, _, e: &InputEvent, _window, cx| {
            if matches!(e, InputEvent::Change) {
                if let Some(h) = this.dm_history.as_mut() {
                    h.revision = None;
                    h.selected = None;
                }
                cx.notify();
            }
        });
        self.dm_history = Some(History {
            owner,
            assets: true,
            input,
            _events: events,
            revision: None,
            query: String::new(),
            hits: vec![],
            selected: None,
            expanded: false,
            filter: Filter::All,
            recent_scroll: gpui::ScrollHandle::new(),
            filter_tabs: std::array::from_fn(|_| SharedTab {
                scroll: gpui::ScrollHandle::new(),
                focus: cx.focus_handle(),
                limit: 40,
            }),
            filter_motion: None,
            nav_gen: 0,
            nav_motion: None,
        });
        cx.notify();
    }
    fn close_dm_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dm_history = None;
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }
    pub(super) fn dm_history_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.dm_find_open() {
            // Keyboard dismissal closes Find instantly and leaves Contact info open.
            self.close_dm_find(false, window, cx);
            return true;
        }
        let Some(h) = self.dm_history.as_mut() else {
            return false;
        };
        if h.assets && (h.expanded || h.filter != Filter::All) {
            let animate = !window.last_input_was_keyboard() && !cx.reduce_motion();
            h.expanded = false;
            h.filter = Filter::All;
            h.filter_motion = None;
            h.nav_gen = h.nav_gen.wrapping_add(1);
            h.nav_motion = animate.then_some((false, Instant::now()));
            cx.notify();
        } else {
            self.close_dm_history(window, cx);
        }
        true
    }
    fn refresh_history_slot(
        slot: &mut History,
        items: &[TranscriptRowItem],
        revision: u64,
        cx: &Context<Self>,
    ) {
        let q = slot.input.read(cx).value().trim().to_lowercase();
        let collect_q = if slot.assets { "" } else { q.as_str() };
        if slot.revision != Some(revision) || (!slot.assets && q != slot.query) {
            slot.hits = collect(items, slot.assets, collect_q);
            for hit in &mut slot.hits {
                hit.owner = Some(slot.owner.clone());
            }
            slot.revision = Some(revision);
            if slot
                .selected
                .as_ref()
                .is_some_and(|r| !slot.hits.iter().any(|v| v.row == *r))
            {
                slot.selected = None;
            }
        }
        slot.query = q;
    }
    fn refresh_dm_hits(&mut self, cx: &Context<Self>) {
        let revision = self.transcript.items_gen();
        let items = &self.transcript.items;
        if let Some(h) = self.dm_history.as_mut() {
            Self::refresh_history_slot(h, items, revision, cx);
        }
    }
    fn refresh_dm_find_hits(&mut self, cx: &Context<Self>) {
        let revision = self.transcript.items_gen();
        let items = &self.transcript.items;
        if let Some(h) = self.dm_find.as_mut() {
            Self::refresh_history_slot(h, items, revision, cx);
        }
    }
    pub(super) fn dm_find_selected_row(&self) -> Option<&str> {
        self.dm_find
            .as_ref()
            .filter(|h| {
                self.dm_find_fx.shown()
                    && Some(&h.owner) == self.current_chat.as_ref()
                    && self.current_chat == self.state.active_tab
            })
            .and_then(|h| h.selected.as_deref())
    }
    fn dm_bound_hit(&self, hit: &Hit) -> bool {
        hit.owner.as_ref().is_some_and(|owner| {
            Some(owner) == self.current_chat.as_ref()
                && self.current_chat == self.state.active_tab
                && self.current_dm_header_bot().is_some()
                && (self.dm_history.as_ref().is_some_and(|h| &h.owner == owner)
                    || self.dm_find.as_ref().is_some_and(|h| &h.owner == owner))
        })
    }
    fn dm_asset_current(&self, hit: &Hit) -> bool {
        self.dm_bound_hit(hit)
            && self.dm_shared_open()
            && self
                .transcript
                .items
                .iter()
                .find(|r| {
                    r.leaving.is_none() && r.row_id() == hit.row && r.message_id == hit.message
                })
                .is_some_and(|row| {
                    collect(std::slice::from_ref(row), true, "")
                        .iter()
                        .any(|now| now.asset == hit.asset)
                })
    }
    fn dm_scroll_to_hit(&mut self, hit: &Hit) -> bool {
        if !self.dm_bound_hit(hit) {
            return false;
        }
        let Some(ix) = self.transcript.items.iter().position(|r| {
            r.leaving.is_none() && r.row_id() == hit.row && r.message_id == hit.message
        }) else {
            return false;
        };
        self.transcript.scroll_to_row(ix);
        if ix > 0 {
            let inset = if self.dm_find_open() {
                super::main_pane::dm_find_clearance()
            } else {
                gpui::px(0.)
            };
            self.transcript.list_state.scroll_to(gpui::ListOffset {
                item_ix: ix,
                offset_in_item: -super::bots::dm_transcript_header_clearance() - zpx(14.) - inset,
            });
        }
        true
    }
    fn dm_find_step(&mut self, dir: isize, _window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_dm_find_hits(cx);
        let Some(h) = self
            .dm_find
            .as_mut()
            .filter(|h| !h.hits.is_empty())
        else {
            return;
        };
        let count = h.hits.len() as isize;
        let ix = h
            .selected
            .as_ref()
            .and_then(|r| h.hits.iter().position(|v| v.row == *r));
        let ix = ix.map_or(if dir < 0 { count - 1 } else { 0 }, |i| {
            (i as isize + dir).rem_euclid(count)
        }) as usize;
        let hit = h.hits[ix].clone();
        h.selected = Some(hit.row.clone());
        self.dm_scroll_to_hit(&hit);
        cx.notify();
    }
    fn show_dm_hit_in_chat(&mut self, hit: &Hit, window: &mut Window, cx: &mut Context<Self>) {
        if self.dm_scroll_to_hit(hit) {
            self.close_dm_history(window, cx);
        }
    }
    /// Never search sibling chats, attachment names or arbitrary absolute paths.
    /// Private storage is not a fallback workspace even if a chat's cwd is a broad directory.
    fn asset_image_path(&self, hit: &Hit, path: &str) -> Option<PathBuf> {
        if !self.dm_bound_hit(hit) {
            return None;
        }
        let owner = hit.owner.as_deref()?;
        let cwd = Path::new(&self.state.chats.get(owner)?.cwd);
        let data = &self.state.data_dir;
        let file = crate::files::document_link_path(path).unwrap_or_else(|| PathBuf::from(path));
        let offered = if file.is_absolute() {
            file
        } else {
            cwd.join(file)
        };
        if !offered.is_absolute() {
            return None;
        }
        let in_host = offered.starts_with(data);
        if !in_host && (!cwd.is_absolute() || !offered.starts_with(cwd)) {
            return None;
        }
        let is_image = matches!(FileKind::of(&offered), FileKind::Image | FileKind::Svg);
        let root = data.canonicalize().ok()?;
        let file = offered.canonicalize().ok()?;
        if !in_host && !file.starts_with(&root) {
            let cwd = cwd.canonicalize().ok()?;
            return (is_image && file.starts_with(cwd) && file.is_file()).then_some(file);
        }
        if !in_host || !file.starts_with(&root) {
            return None;
        }
        // Engine-owned user attachments are content addressed. The exact id/path
        // pair has to belong to this message; knowledge of a neighboring hash isn't enough.
        let member = self
            .doc_views
            .get(&hit.message)
            .and_then(|v| v["attachments"].as_array())
            .is_some_and(|items| {
                items.iter().any(|item| {
                    let Some(id) = item["id"]
                        .as_str()
                        .filter(|id| keel_proto::Attachment::valid_id(id))
                    else {
                        return false;
                    };
                    let Some(record) = item["path"].as_str() else {
                        return false;
                    };
                    let recorded = Path::new(record);
                    recorded == offered
                        && offered.file_name().is_some_and(|n| n == id)
                        && offered
                            .parent()
                            .and_then(Path::file_name)
                            .is_some_and(|n| n == "attachments")
                })
            });
        let canonical_exact = offered
            .strip_prefix(data)
            .ok()
            .is_some_and(|suffix| root.join(suffix) == file);
        if member && canonical_exact && file.is_file() {
            return Some(file);
        }
        if !canonical_exact || !is_image || !file.is_file() {
            return None;
        }
        let board = keel_proto::modeling::board_dir(&root, owner);
        let safe_id = !owner.is_empty()
            && owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        let shots = safe_id.then(|| root.join("screenshots").join(owner));
        if board
            .as_deref()
            .is_some_and(|dir| file.parent() == Some(dir) || file.parent().is_some_and(|parent| parent.parent() == Some(dir) && keel_proto::modeling::is_saved_revision(parent)))
            || shots.as_deref().is_some_and(|dir| file.starts_with(dir))
        {
            return Some(file);
        }
        // Ordinary conversation workspaces may also be located inside the app data
        // directory. Only permit the exact chat workspace, never a host library.
        let private = ["modeling", "screenshots", "profiles", "orgs", "attachments"];
        let relative = file.strip_prefix(&root).ok()?;
        if private.iter().any(|p| relative.starts_with(p)) {
            return None;
        }
        let cwd = cwd.canonicalize().ok()?;
        (cwd != root && cwd.starts_with(&root) && file.starts_with(cwd)).then_some(file)
    }
    fn open_dm_asset(
        &mut self,
        hit: &Hit,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dm_asset_current(hit) {
            return;
        }
        match hit.asset.as_ref() {
            Some(Asset::Images(paths)) if index < paths.len() => {
                let mut images = Vec::new();
                let mut start = None;
                for (i, path) in paths.iter().enumerate() {
                    if let Some(file) = self.asset_image_path(hit, path) {
                        if i == index {
                            start = Some(images.len());
                        }
                        images.push(file);
                    }
                }
                if let Some(at) = start {
                    self.open_image_gallery(images, at, cx);
                } else {
                    self.report(
                        "Preview unavailable",
                        "This image is missing or isn't part of this conversation’s workspace.",
                    );
                    cx.notify();
                }
            }
            Some(Asset::Scene(path)) => {
                if let Some(p) = self.asset_image_path(hit, path) {
                    self.open_image_gallery(vec![p], 0, cx);
                } else {
                    self.report(
                        "Preview unavailable",
                        "The saved poster is missing or belongs to another conversation.",
                    );
                    cx.notify();
                }
            }
            Some(Asset::Svg(path) | Asset::File(path)) => {
                self.open_file_result(path.into(), window, cx)
            }
            Some(Asset::Link(path)) => {
                if let Some(url) = web_url(path) {
                    cx.open_url(url.as_str());
                }
            }
            Some(Asset::Video { .. } | Asset::Frame(_)) => self.show_dm_hit_in_chat(hit, window, cx),
            _ => {}
        }
    }

    pub(super) fn render_dm_find(
        &mut self,
        bot: &Bot,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let now = Instant::now();
        if self.current_chat != self.state.active_tab || !self.dm_find_mounted(now) {
            return None;
        }
        self.refresh_dm_find_hits(cx);
        let reduced = self.reduced();
        if !reduced && self.dm_find_fx.animating(now) {
            window.request_animation_frame();
        }
        let look = if reduced {
            if !self.dm_find_fx.shown() {
                return None;
            }
            crate::motion::Look::REST
        } else {
            self.dm_find_fx.look_at(now)
        };
        let leaving = self.dm_find_fx.leaving(now);
        let h = self.dm_find.as_ref()?;
        let input = h.input.clone();
        let count = h.hits.len();
        let selected = h
            .selected
            .as_ref()
            .and_then(|r| h.hits.iter().position(|v| v.row == *r));
        let status = if h.query.is_empty() {
            String::new()
        } else if count == 0 {
            "No matches".into()
        } else if let Some(ix) = selected {
            format!("{} of {count}", ix + 1)
        } else {
            format!("{count} match{}", if count == 1 { "" } else { "es" })
        };
        let snippet = h.hits.get(selected.unwrap_or(0)).cloned();
        let mut bar = div()
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .max_w(zpx(480.))
            .p(zpx(6.))
            .gap(zpx(4.))
            .rounded(zpx(14.))
            .bg(c(t.floating))
            .border_1()
            .border_color(c(t.border).opacity(if super::controls::is_dark(t) {
                0.85
            } else {
                0.95
            }))
            .shadow(crate::style::elevation_floating(t))
            .text_color(c(t.text_muted))
            .t_small();
        let mut field = div()
            .flex()
            .items_center()
            .gap(zpx(6.))
            .px(zpx(6.))
            .min_h(zpx(34.))
            .child(Icon::Search.el(zpx(14.5)).text_color(c(t.text_faint)))
            .child(div().flex_1().min_w_0().child(input))
            .when(!status.is_empty(), |d| {
                d.child(
                    div()
                        .tabular_figures()
                        .text_size(zpx(11.))
                        .text_color(c(t.text_faint))
                        .child(status),
                )
            });
        for (id, label, icon, dir) in [
            ("dm-find-prev", "Previous match", Icon::Back, -1),
            ("dm-find-next", "Next match", Icon::Forward, 1),
        ] {
            field = field.child(
                icon_button(id, icon, t)
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .opacity(if count > 0 { 1. } else { 0.35 })
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.dm_find_step(dir, w, cx)
                    })),
            );
        }
        field = field.child(
            icon_button("dm-find-close", Icon::Close, t)
                .role(gpui::Role::Button)
                .aria_label("Close Find")
                .focusable()
                .tab_stop(true)
                .on_click(cx.listener(|this, event: &ClickEvent, w, cx| {
                    this.close_dm_find(!event.is_keyboard(), w, cx)
                })),
        );
        bar = bar.child(field);
        if let Some(hit) = snippet {
            let by = if hit.kind == "Teammate" {
                bot.name.clone()
            } else {
                hit.kind.into()
            };
            bar = bar.child(
                self.history_button("dm-find-snippet", "Go to matching message", t)
                    .p(zpx(6.))
                    .gap(zpx(5.))
                    .child(
                        div()
                            .text_color(c(t.text_muted))
                            .text_size(zpx(11.))
                            .child(by),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(hit.label.clone()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.dm_scroll_to_hit(&hit) {
                            if let Some(h) = this.dm_find.as_mut() {
                                h.selected = Some(hit.row.clone());
                            }
                            cx.notify();
                        }
                    })),
            );
        }
        if leaving {
            bar = bar.child(div().absolute().inset_0().occlude());
        }
        Some(
            div()
                .relative()
                .w_full()
                .max_w(zpx(480.))
                .top(zpx(look.dy))
                .opacity(look.opacity)
                .child(bar)
                .into_any_element(),
        )
    }

    pub(super) fn render_dm_history(
        &mut self,
        bot: &Bot,
        compact: bool,
        panel_w: f32,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.current_chat != self.state.active_tab || !self.dm_shared_open() {
            return None;
        }
        self.refresh_dm_hits(cx);
        let h = self.dm_history.as_mut()?;
        let input = h.input.clone();
        let history_id = input.entity_id();

        let expanded = h.expanded;
        let nav_gen = h.nav_gen;
        let nav_motion = h.nav_motion;
        let filter = h.filter;
        let query = h.query.clone();
        let total_count = h.hits.len();
        let paint = if !window.last_input_was_keyboard() && !cx.reduce_motion() {
            h.filter_paint(Instant::now())
        } else {
            SharedFilterPaint::settled(filter)
        };
        if paint.moving {
            window.request_animation_frame();
        } else {
            h.filter_motion = None;
        }
        let tab = &h.filter_tabs[filter.ix()];
        let tab_limit = tab.limit;
        let scroll = if !expanded {
            h.recent_scroll.clone()
        } else {
            tab.scroll.clone()
        };
        let tab_focus = std::array::from_fn::<_, 5, _>(|i| h.filter_tabs[i].focus.clone());

        let query_hits: Vec<Hit> = h
            .hits
            .iter()
            .filter(|hit| hit.asset.is_some() && hit_matches_query(hit, &query))
            .cloned()
            .collect();
        let mut media_hits = Vec::new();
        let mut model_hits = Vec::new();
        let mut file_hits = Vec::new();
        let mut link_hits = Vec::new();
        for hit in &query_hits {
            if let Some(asset) = hit.asset.as_ref() {
                if Filter::Media.includes(asset) {
                    media_hits.push(hit.clone());
                } else if Filter::Models.includes(asset) {
                    model_hits.push(hit.clone());
                } else if Filter::Files.includes(asset) {
                    file_hits.push(hit.clone());
                } else if Filter::Links.includes(asset) {
                    link_hits.push(hit.clone());
                }
            }
        }
        let header_left_pad = if compact {
            gpui::px(self.workspace_titlebar_left(12.))
        } else {
            zpx(12.)
        };
        let (nav_forward, nav_started) = nav_motion
            .map_or((true, None), |(forward, at)| (forward, Some(at)));
        let nav_reduced = window.last_input_was_keyboard() || cx.reduce_motion();

        // Compute responsive thumbnail dimensions inside the grouped card/gallery rail.
        let zoom = crate::style::zoom();
        let rail_cap = 460. * zoom;
        let inner_w = (panel_w.min(rail_cap) - 28. * zoom).max(180. * zoom);
        let tile_side_px = (((inner_w / zoom) - 8.) / 3.).floor().clamp(68., 140.);
        let card_tile_3_px = (((inner_w / zoom) - 16. - 8.) / 3.).floor().clamp(64., 136.);
        let card_tile_2_px = (((inner_w / zoom) - 16. - 6.) / 2.).floor().clamp(96., 196.);
        let model_side_px = (((inner_w / zoom) - 8.) / 2.).floor().clamp(108., 196.);

        let close_btn = |id: &'static str, cx: &mut Context<Self>| {
            super::controls::close_icon_button(id, t)
                .relative()
                .role(gpui::Role::Button)
                .aria_label("Close Contact info")
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                .keel_tooltip(move |_, cx| {
                    cx.new(|_| super::tooltip::Tip::new("Close", t)).into()
                })
                .on_click(
                    cx.listener(|this, _: &ClickEvent, w, cx| this.close_dm_history(w, cx)),
                )
        };

        if !expanded {
            let accent = c(bot.appearance.color.accent_rgba());
            let dark = super::controls::is_dark(t);
            let glow_alpha = if dark { 0.11 } else { 0.12 };
            let profile_header = self.render_contact_profile_header(bot, t, cx);
            let shared_card = self.render_contact_shared_card(
                total_count,
                &media_hits,
                &model_hits,
                &file_hits,
                &link_hits,
                history_id,
                card_tile_2_px,
                card_tile_3_px,
                t,
                cx,
            );
            let notes_card = self.render_contact_notes_section(bot, t, cx);
            let details_card = self.render_contact_details_section(bot, t, window, cx);

            let overview_rail = div()
                .relative()
                .w_full()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(zpx(236.))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(zpx(96.))
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(accent.opacity(glow_alpha), 0.),
                                    gpui::linear_color_stop(accent.opacity(glow_alpha * 0.34), 1.),
                                )),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(zpx(96.))
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(accent.opacity(glow_alpha * 0.34), 0.),
                                    gpui::linear_color_stop(accent.opacity(0.), 1.),
                                )),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .max_w(zpx(460.))
                        .mx_auto()
                        .px(zpx(14.))
                        .pt(zpx(34.))
                        .pb(zpx(28.))
                        .flex()
                        .flex_col()
                        .gap(zpx(16.))
                        .child(profile_header)
                        .child(shared_card)
                        .child(notes_card)
                        .child(details_card),
                );

            let floating_top = div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(zpx(42.))
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .pl(header_left_pad)
                .pr(zpx(10.))
                .child(drag_region("dm-shared-titlebar").absolute().inset_0())
                .child(close_btn("dm-shared-close", cx));

            let overview = div()
                .relative()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .h_full()
                .child(
                    div()
                        .id(("dm-contact-scroll", history_id))
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .child(overview_rail),
                )
                .child(floating_top);

            return Some(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(c(t.window))
                    .text_color(c(t.text))
                    .t_small()
                    .child(crate::motion::detail_navigation(
                        overview,
                        ("dm-contact-nav", nav_gen),
                        nav_forward,
                        nav_started,
                        nav_reduced,
                    ))
                    .into_any_element(),
            );
        }

        // Drilled-in Shared Gallery sub-view (‹ Back returns to Contact info overview).
        let top_bar = div()
            .relative()
            .w_full()
            .flex_none()
            .h(zpx(44.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pl(header_left_pad)
            .pr(zpx(10.))
            .child(drag_region("dm-shared-titlebar").absolute().inset_0())
            .child(
                super::controls::icon_button("dm-shared-back", Icon::Back, t)
                    .relative()
                    .role(gpui::Role::Button)
                    .aria_label("Back to Contact info")
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| super::tooltip::Tip::new("Back", t)).into()
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                        this.dm_history_back(w, cx);
                    })),
            )
            .child(
                div()
                    .relative()
                    .text_size(zpx(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .child("Shared"),
            )
            .child(close_btn("dm-shared-close", cx));

        // Minimal underline tab strip dedicated to the Shared gallery.
        let mut strip = div()
            .id("dm-shared-filter-tabs")
            .role(gpui::Role::TabList)
            .aria_label("Shared item categories")
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(contact_card_divider(t))
            .flex()
            .items_center();
        for f in Filter::ALL {
            let selected = filter == f;
            let bar_alpha = paint.pills[f.ix()];
            strip = strip.child(
                div()
                    .id(format!("dm-filter-{}", f.label()))
                    .role(gpui::Role::Tab)
                    .aria_label(f.label())
                    .aria_selected(selected)
                    .track_focus(&tab_focus[f.ix()])
                    .tab_stop(selected)
                    .flex_1()
                    .min_w_0()
                    .h(zpx(34.))
                    .relative()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.text_color(c(t.text)))
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                    .child(
                        div()
                            .truncate()
                            .text_size(zpx(12.))
                            .font_weight(if selected {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(c(if selected { t.text } else { t.text_muted }))
                            .child(f.label()),
                    )
                    .when(bar_alpha > 0.02, |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(gpui::px(-1.))
                                .left(zpx(10.))
                                .right(zpx(10.))
                                .h(gpui::px(2.))
                                .rounded_full()
                                .bg(c(t.text).opacity(bar_alpha)),
                        )
                    })
                    .on_key_down(cx.listener(
                        move |this, e: &gpui::KeyDownEvent, window, cx| {
                            if !e.keystroke.modifiers.modified()
                                && let Some(next) = f.from_nav_key(&e.keystroke.key)
                                && this.dm_shared_open()
                                && let Some(h) = this
                                    .dm_history
                                    .as_mut()
                                    .filter(|h| h.input.entity_id() == history_id)
                            {
                                h.expanded = true;
                                h.select_filter(next, Instant::now(), false);
                                h.filter_tabs[next.ix()].focus.focus(window, cx);
                                cx.stop_propagation();
                                cx.notify();
                            }
                        },
                    ))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if this.dm_shared_open()
                            && let Some(h) = this
                                .dm_history
                                .as_mut()
                                .filter(|h| h.input.entity_id() == history_id)
                        {
                            let animate = !event.is_keyboard() && !cx.reduce_motion();
                            h.expanded = true;
                            h.select_filter(f, Instant::now(), animate);
                            cx.notify();
                        }
                    })),
            );
        }

        let show_filter_input = total_count >= 12 || !query.is_empty();
        let search_row = show_filter_input.then(|| {
            input.update(cx, |s, _| {
                s.set_editor_style(super::editor_style(t));
            });
            let clear_input = input.clone();
            div()
                .w_full()
                .flex_none()
                .h(zpx(32.))
                .px(zpx(11.))
                .rounded_full()
                .bg(contact_card_bg(t))
                .border_1()
                .border_color(contact_card_border(t))
                .flex()
                .items_center()
                .gap(zpx(6.))
                .child(Icon::Search.el(zpx(12.5)).text_color(c(t.text_faint)))
                .child(div().flex_1().min_w_0().child(input.clone()))
                .when(!query.is_empty(), |d| {
                    d.child(
                        div()
                            .id("dm-shared-clear-query")
                            .role(gpui::Role::Button)
                            .aria_label("Clear filter")
                            .size(zpx(18.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(c(t.text_muted))
                            .hover_fade(c(t.hover), None)
                            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                            .child(Icon::Close.el(zpx(10.)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                clear_input.update(cx, |s, cx| s.set_value("", window, cx));
                                if let Some(h) = this.dm_history.as_mut() {
                                    h.query.clear();
                                }
                                cx.notify();
                            })),
                    )
                })
        });

        let mut body_col = div()
            .id((filter.body_id(), history_id))
            .role(gpui::Role::TabPanel)
            .aria_label(filter.label())
            .relative()
            .top(zpx(paint.drop))
            .opacity(paint.opacity)
            .w_full()
            .flex()
            .flex_col()
            .gap(zpx(16.));

        let active_matching_count = match filter {
            Filter::All => query_hits.len(),
            Filter::Media => media_hits.len(),
            Filter::Models => model_hits.len(),
            Filter::Files => file_hits.len(),
            Filter::Links => link_hits.len(),
        };

        if total_count == 0 {
            body_col = body_col.child(self.render_dm_shared_quiet_empty(
                Icon::Image,
                "No shared items yet",
                format!(
                    "Photos, 3D models, files, and links shared with {} appear here.",
                    bot.name
                ),
                None,
                t,
                cx,
            ));
        } else if !query.is_empty() && active_matching_count == 0 {
            body_col = body_col.child(self.render_dm_shared_query_empty(input.clone(), &query, t, cx));
        } else if active_matching_count == 0 {
            let back = (total_count > 0 && filter != Filter::All).then_some((total_count, history_id));
            body_col = body_col.child(self.render_dm_shared_quiet_empty(
                filter.icon(),
                filter.empty_title(),
                filter.empty_hint().to_string(),
                back,
                t,
                cx,
            ));
        } else {
            let pool: Vec<Hit> = match filter {
                Filter::All => query_hits,
                Filter::Media => media_hits,
                Filter::Models => model_hits,
                Filter::Files => file_hits,
                Filter::Links => link_hits,
            };
            let visible_len = pool.len().min(tab_limit);
            let remaining = pool.len().saturating_sub(visible_len);
            let visible_hits = &pool[..visible_len];

            let mut day_groups: Vec<(String, Vec<(usize, Hit)>)> = Vec::new();
            for (i, hit) in visible_hits.iter().enumerate() {
                let date = day_label(
                    self.doc_views
                        .get(&hit.message)
                        .and_then(|v| v["created_at"].as_i64()),
                );
                if day_groups.last().is_some_and(|(label, _)| label == &date) {
                    day_groups.last_mut().unwrap().1.push((i, hit.clone()));
                } else {
                    day_groups.push((date, vec![(i, hit.clone())]));
                }
            }

            for (date, items) in day_groups {
                let mut group = div().w_full().flex_none().flex().flex_col().gap(zpx(8.)).child(
                    div()
                        .px(zpx(4.))
                        .text_size(zpx(11.5))
                        .line_height(zpx(15.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text_muted))
                        .child(date),
                );
                match filter {
                    Filter::Media => {
                        let only_hits: Vec<Hit> = items.iter().map(|(_, h)| h.clone()).collect();
                        let base_ix = items.first().map_or(0, |(i, _)| *i);
                        group = group.child(self.render_dm_photo_wall(&only_hits, base_ix, tile_side_px, false, t, cx));
                    }
                    Filter::Models => {
                        let only_hits: Vec<Hit> = items.iter().map(|(_, h)| h.clone()).collect();
                        let base_ix = items.first().map_or(0, |(i, _)| *i);
                        group = group.child(self.render_dm_model_grid(&only_hits, base_ix, model_side_px, t, cx));
                    }
                    Filter::Files | Filter::Links => {
                        let only_hits: Vec<Hit> = items.iter().map(|(_, h)| h.clone()).collect();
                        let base_ix = items.first().map_or(0, |(i, _)| *i);
                        group = group.child(self.render_dm_grouped_rows(&only_hits, base_ix, t, cx));
                    }
                    Filter::All => {
                        let media: Vec<Hit> = items
                            .iter()
                            .filter(|(_, h)| h.asset.as_ref().is_some_and(|a| Filter::Media.includes(a)))
                            .map(|(_, h)| h.clone())
                            .collect();
                        let models: Vec<Hit> = items
                            .iter()
                            .filter(|(_, h)| h.asset.as_ref().is_some_and(|a| Filter::Models.includes(a)))
                            .map(|(_, h)| h.clone())
                            .collect();
                        let rows: Vec<Hit> = items
                            .iter()
                            .filter(|(_, h)| {
                                h.asset
                                    .as_ref()
                                    .is_some_and(|a| Filter::Files.includes(a) || Filter::Links.includes(a))
                            })
                            .map(|(_, h)| h.clone())
                            .collect();
                        let base_ix = items.first().map_or(0, |(i, _)| *i);
                        if !media.is_empty() {
                            group = group.child(self.render_dm_photo_wall(&media, base_ix, tile_side_px, false, t, cx));
                        }
                        if !models.is_empty() {
                            group = group.child(self.render_dm_model_grid(&models, base_ix + media.len(), model_side_px, t, cx));
                        }
                        if !rows.is_empty() {
                            group = group.child(self.render_dm_grouped_rows(&rows, base_ix + media.len() + models.len(), t, cx));
                        }
                    }
                }
                body_col = body_col.child(group);
            }

            if remaining > 0 {
                body_col = body_col.child(
                    div().w_full().flex().justify_center().pt(zpx(4.)).child(
                        div()
                            .id("dm-shared-more")
                            .role(gpui::Role::Button)
                            .aria_label("Show more shared items")
                            .focusable()
                            .tab_stop(true)
                            .h(zpx(30.))
                            .px(zpx(14.))
                            .rounded_full()
                            .bg(contact_card_bg(t))
                            .border_1()
                            .border_color(contact_card_border(t))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .tabular_figures()
                            .text_size(zpx(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text))
                            .hover_fade(c(t.hover), None)
                            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                            .child(format!("Show more ({remaining})"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if this.dm_shared_open()
                                    && let Some(h) = this.dm_history.as_mut().filter(|h| {
                                        h.input.entity_id() == history_id && h.filter == filter
                                    })
                                {
                                    let tab = &mut h.filter_tabs[filter.ix()];
                                    tab.limit = tab.limit.saturating_add(40);
                                    cx.notify();
                                }
                            })),
                    ),
                );
            }
        }

        let is_empty_state = total_count == 0 || active_matching_count == 0;
        if is_empty_state {
            body_col = body_col
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .pb(zpx(48.));
        }

        let scroll_rail = div()
            .w_full()
            .max_w(zpx(460.))
            .mx_auto()
            .px(zpx(14.))
            .pt(zpx(12.))
            .pb(zpx(24.))
            .when(is_empty_state, |d| d.flex_1().min_h_0())
            .flex()
            .flex_col()
            .gap(zpx(14.))
            .children(search_row)
            .child(body_col);

        let content_area = if is_empty_state {
            div()
                .id(("dm-shared-empty-stage", history_id))
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(scroll_rail)
                .into_any_element()
        } else {
            div()
                .id(("dm-shared-scroll", history_id))
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(scroll_rail)
                .into_any_element()
        };

        let gallery = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .child(top_bar)
            .child(div().px(zpx(14.)).flex_none().child(strip))
            .child(content_area);

        Some(
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .h_full()
                .flex()
                .flex_col()
                .bg(c(t.window))
                .text_color(c(t.text))
                .t_small()
                .child(crate::motion::detail_navigation(
                    gallery,
                    ("dm-contact-nav", nav_gen),
                    nav_forward,
                    nav_started,
                    nav_reduced,
                ))
                .into_any_element(),
        )
    }

    fn render_contact_profile_header(
        &self,
        bot: &Bot,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduced = self.reduced();
        let is_creator = bot.is_creator();
        let accent = c(bot.appearance.color.accent_rgba());
        let avatar_path = self.bot_avatar_path(bot);
        let status = self.bot_display_status(bot);
        let mood = match status {
            DisplayStatus::Running => crate::teammate_avatar::BotMood::Working,
            DisplayStatus::AwaitingInput => crate::teammate_avatar::BotMood::Awaiting,
            _ => crate::teammate_avatar::BotMood::Idle,
        };
        let status_label: Option<(&'static str, gpui::Hsla)> = match status {
            DisplayStatus::Running => Some(("Working…", accent)),
            DisplayStatus::AwaitingInput => Some(("Waiting for reply", c(t.warning))),
            DisplayStatus::Aborted => Some(("Stopped", c(t.danger))),
            DisplayStatus::Idle | DisplayStatus::Unknown => None,
        };
        let brief = super::bots::contact_about_text(bot);

        let avatar_size = 76.0_f32;
        let inner_avatar = if avatar_path.is_some() {
            avatar_size
        } else {
            (avatar_size * 0.84).round()
        };
        let cust_id_avatar = bot.id.clone();
        let portrait = div()
            .id("dm-contact-profile-avatar")
            .size(zpx(avatar_size))
            .rounded_full()
            .bg(accent.opacity(0.15))
            .border_1()
            .border_color(accent.opacity(0.28))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .when(!is_creator, |d| {
                d.cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .active(|s| s.opacity(0.8))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_bot_customizer(&cust_id_avatar, window, cx);
                    }))
            })
            .child(crate::teammate_avatar::render_bot_avatar(
                &bot.id,
                bot.appearance,
                avatar_path.as_deref(),
                is_creator,
                mood,
                inner_avatar,
                self.clock_epoch,
                t,
                reduced,
            ));

        let pill_btn = |id: &'static str, icon: Icon, label: &'static str| {
            div()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(label)
                .focusable()
                .tab_stop(true)
                .h(zpx(32.))
                .px(zpx(15.))
                .rounded_full()
                .bg(contact_card_bg(t))
                .border_1()
                .border_color(contact_card_border(t))
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(zpx(6.))
                .cursor_pointer()
                .text_color(c(t.text))
                .hover_fade(c(t.hover), None)
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                .child(icon.el(zpx(13.5)).text_color(c(t.text_muted)))
                .child(
                    div()
                        .text_size(zpx(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .child(label),
                )
        };

        let cust_id = bot.id.clone();
        let mut actions = div()
            .pt(zpx(4.))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(zpx(8.))
            .child(
                pill_btn("dm-contact-act-search", Icon::Search, "Search").on_click(
                    cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.open_dm_find(!event.is_keyboard(), window, cx);
                    }),
                ),
            );
        if !is_creator {
            actions = actions.child(
                pill_btn("dm-contact-act-customize", Icon::PenLine, "Customize").on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_bot_customizer(&cust_id, window, cx);
                    }),
                ),
            );
        }

        div()
            .w_full()
            .flex_none()
            .pb(zpx(2.))
            .flex()
            .flex_col()
            .items_center()
            .gap(zpx(10.))
            .child(portrait)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(zpx(4.))
                    .child(
                        div()
                            .text_size(zpx(18.))
                            .line_height(zpx(23.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c(t.text))
                            .text_center()
                            .child(bot.name.clone()),
                    )
                    .when_some(status_label, |d, (label, color)| {
                        d.child(
                            div()
                                .px(zpx(8.))
                                .py(zpx(2.))
                                .rounded_full()
                                .bg(color.opacity(0.12))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(5.))
                                .child(div().size(zpx(5.)).rounded_full().bg(color))
                                .child(
                                    div()
                                        .text_size(zpx(11.))
                                        .line_height(zpx(14.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(color)
                                        .child(label),
                                ),
                        )
                    })
                    .when_some(brief, |d, about| {
                        d.child(
                            div()
                                .max_w(zpx(284.))
                                .text_size(zpx(12.5))
                                .line_height(zpx(17.5))
                                .text_color(c(t.text_muted))
                                .text_center()
                                .child(about),
                        )
                    }),
            )
            .child(actions)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_contact_shared_card(
        &self,
        total_count: usize,
        media_hits: &[Hit],
        model_hits: &[Hit],
        file_hits: &[Hit],
        link_hits: &[Hit],
        history_id: gpui::EntityId,
        card_tile_2_px: f32,
        card_tile_3_px: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card_bg = contact_card_bg(t);
        let card_border = contact_card_border(t);
        let divider = contact_card_divider(t);

        let header = div()
            .w_full()
            .pl(zpx(4.))
            .pr(zpx(6.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(contact_section_label("Shared", t))
            .when(total_count > 0, |d| {
                d.child(
                    div()
                        .id("dm-shared-see-all")
                        .role(gpui::Role::Button)
                        .aria_label("See all shared items")
                        .focusable()
                        .tab_stop(true)
                        .px(zpx(6.))
                        .py(zpx(2.))
                        .rounded(zpx(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(3.))
                        .cursor_pointer()
                        .text_size(zpx(11.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text_muted))
                        .hover(|s| s.text_color(c(t.text)))
                        .hover_fade(c(t.hover), None)
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                        .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                        .child("See all")
                        .child(right_chevron(10., c(t.text_faint)))
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            if this.dm_shared_open()
                                && let Some(h) = this
                                    .dm_history
                                    .as_mut()
                                    .filter(|h| h.input.entity_id() == history_id)
                            {
                                let animate = !event.is_keyboard() && !cx.reduce_motion();
                                h.expanded = true;
                                h.nav_gen = h.nav_gen.wrapping_add(1);
                                h.nav_motion = animate.then_some((true, Instant::now()));
                                h.select_filter(Filter::All, Instant::now(), false);
                                cx.notify();
                            }
                        })),
                )
            });

        let mut card = div()
            .w_full()
            .rounded(crate::style::r_lg())
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .overflow_hidden()
            .flex()
            .flex_col();

        if total_count == 0 {
            card = card.child(
                div()
                    .w_full()
                    .px(zpx(12.))
                    .py(zpx(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(11.))
                    .child(
                        div()
                            .size(zpx(34.))
                            .flex_none()
                            .rounded(zpx(8.))
                            .bg(c(t.text).opacity(0.05))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(c(t.text_faint))
                            .child(Icon::Image.el(zpx(15.))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(zpx(1.))
                            .child(
                                div()
                                    .text_size(zpx(12.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text_muted))
                                    .child("No shared items yet"),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zpx(11.))
                                    .text_color(c(t.text_faint))
                                    .child("Photos, 3D, files, and links appear here"),
                            ),
                    ),
            );
        } else {
            let mut has_block = false;
            if media_hits.len() == 1 {
                card = card.child(self.dm_featured_media_row(media_hits[0].clone(), t, cx));
                has_block = true;
            } else if media_hits.len() == 2 {
                card = card.child(
                    div()
                        .w_full()
                        .p(zpx(8.))
                        .flex()
                        .flex_row()
                        .gap(zpx(6.))
                        .child(self.dm_photo_cell(media_hits[0].clone(), 0, card_tile_2_px, true, t, cx))
                        .child(self.dm_photo_cell(media_hits[1].clone(), 1, card_tile_2_px, true, t, cx)),
                );
                has_block = true;
            } else if media_hits.len() >= 3 {
                card = card.child(
                    div()
                        .w_full()
                        .p(zpx(8.))
                        .child(self.render_dm_photo_wall(
                            &media_hits[..media_hits.len().min(6)],
                            0,
                            card_tile_3_px,
                            true,
                            t,
                            cx,
                        )),
                );
                has_block = true;
            }

            let other_count = usize::from(!model_hits.is_empty())
                + usize::from(!file_hits.is_empty())
                + usize::from(!link_hits.is_empty());
            let mut categories: Vec<(Filter, usize, gpui::Hsla)> = Vec::new();
            if media_hits.len() > 1 && other_count > 0 {
                categories.push((Filter::Media, media_hits.len(), c(t.info)));
            }
            if !model_hits.is_empty() {
                categories.push((Filter::Models, model_hits.len(), c(t.warning)));
            }
            if !file_hits.is_empty() {
                categories.push((Filter::Files, file_hits.len(), c(t.info)));
            }
            if !link_hits.is_empty() {
                categories.push((Filter::Links, link_hits.len(), c(t.success)));
            }

            for (cat, count, tint) in categories {
                if has_block {
                    card = card.child(div().mx(zpx(12.)).h(gpui::px(1.)).bg(divider));
                }
                has_block = true;
                card = card.child(
                    div()
                        .id(format!("dm-shared-jump-{}", cat.label()))
                        .role(gpui::Role::Button)
                        .aria_label(format!("Open {} ({count})", cat.label()))
                        .focusable()
                        .tab_stop(true)
                        .w_full()
                        .h(zpx(40.))
                        .px(zpx(12.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(zpx(10.))
                        .cursor_pointer()
                        .hover_fade(c(t.hover), None)
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                        .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(10.))
                                .child(
                                    div()
                                        .size(zpx(24.))
                                        .flex_none()
                                        .rounded(zpx(6.))
                                        .bg(tint.opacity(0.13))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(tint)
                                        .child(cat.icon().el(zpx(13.))),
                                )
                                .child(
                                    div()
                                        .text_size(zpx(12.5))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(c(t.text))
                                        .child(cat.label()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(6.))
                                .child(
                                    div()
                                        .tabular_figures()
                                        .text_size(zpx(12.))
                                        .text_color(c(t.text_muted))
                                        .child(count.to_string()),
                                )
                                .child(right_chevron(12., c(t.text_faint))),
                        )
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            if this.dm_shared_open()
                                && let Some(h) = this
                                    .dm_history
                                    .as_mut()
                                    .filter(|h| h.input.entity_id() == history_id)
                            {
                                let animate = !event.is_keyboard() && !cx.reduce_motion();
                                h.expanded = true;
                                h.nav_gen = h.nav_gen.wrapping_add(1);
                                h.nav_motion = animate.then_some((true, Instant::now()));
                                h.select_filter(cat, Instant::now(), false);
                                cx.notify();
                            }
                        })),
                );
            }
        }

        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(zpx(6.))
            .child(header)
            .child(card)
            .into_any_element()
    }

    /// Adaptive single-item media row inside the Shared card so a lone SVG/photo
    /// looks intentionally framed instead of stranded in 66% empty grid space.
    fn dm_featured_media_row(&self, hit: Hit, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let Some(asset) = hit.asset.as_ref() else {
            return div().into_any_element();
        };
        let key = format!("feat:{}:{}", hit.message, hit.row);
        let group = format!("dm-feat-{key}");
        let is_svg = is_svg_hit(&hit);
        let is_video = matches!(asset, Asset::Video { .. });
        let paths = asset.paths();
        let date = day_label(
            self.doc_views
                .get(&hit.message)
                .and_then(|v| v["created_at"].as_i64()),
        );
        let kind_text = match asset {
            Asset::Images(v) if v.len() > 1 => format!("{} images", v.len()),
            Asset::Video { .. } => "Video".to_string(),
            _ if is_svg => "SVG".to_string(),
            _ => "Image".to_string(),
        };
        let meta = if date == "Date unavailable" {
            kind_text
        } else {
            format!("{kind_text} · {date}")
        };
        let thumb_bg = if super::controls::is_dark(t) {
            c(t.window)
        } else {
            c(t.surface)
        };
        let thumb: AnyElement = match asset {
            Asset::Video {
                poster: Some(p), ..
            } => div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(self.dm_media_thumb(&hit, p, true))
                .child(
                    div()
                        .absolute()
                        .size(zpx(20.))
                        .rounded_full()
                        .bg(gpui::black().opacity(0.56))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(gpui::white())
                        .child(Icon::Play.el(zpx(10.))),
                )
                .into_any_element(),
            Asset::Video { .. } => Icon::Play.el(zpx(18.)).text_color(c(t.text_muted)).into_any_element(),
            Asset::Svg(p) => div()
                .size_full()
                .p(zpx(4.))
                .flex()
                .items_center()
                .justify_center()
                .child(self.dm_media_thumb(&hit, p, false))
                .into_any_element(),
            _ => paths
                .first()
                .map(|p| {
                    if is_svg {
                        div()
                            .size_full()
                            .p(zpx(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(self.dm_media_thumb(&hit, p, false))
                            .into_any_element()
                    } else {
                        self.dm_media_thumb(&hit, p, true)
                    }
                })
                .unwrap_or_else(|| Icon::Image.el(zpx(16.)).into_any_element()),
        };
        let open_hit = hit.clone();
        let source = self.dm_source_button(&hit, &key, &group, false, t, cx);

        div()
            .id(format!("dm-shared-feat-wrap-{key}"))
            .group(group)
            .w_full()
            .pr(zpx(12.))
            .flex()
            .flex_row()
            .items_center()
            .hover_fade(c(t.hover), None)
            .child(
                div()
                    .id(format!("dm-shared-feat-{key}"))
                    .role(gpui::Role::Button)
                    .aria_label(format!(
                        "{} {}",
                        if is_video { "Play in chat" } else { "Open" },
                        hit.label
                    ))
                    .focusable()
                    .tab_stop(true)
                    .flex_1()
                    .min_w_0()
                    .p(zpx(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(11.))
                    .cursor_pointer()
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                    .child(
                        div()
                            .size(zpx(52.))
                            .flex_none()
                            .rounded(zpx(8.))
                            .bg(thumb_bg)
                            .border_1()
                            .border_color(contact_card_border(t))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(thumb),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(zpx(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zpx(12.5))
                                    .line_height(zpx(16.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .child(hit.label.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zpx(11.))
                                    .line_height(zpx(14.5))
                                    .text_color(c(t.text_muted))
                                    .child(meta),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.open_dm_asset(&open_hit, 0, w, cx)
                    })),
            )
            .child(source)
            .child(div().pl(zpx(4.)).child(right_chevron(12., c(t.text_faint))))
            .into_any_element()
    }

    fn render_dm_shared_quiet_empty(
        &self,
        icon: Icon,
        title: &'static str,
        hint: String,
        view_all: Option<(usize, gpui::EntityId)>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .py(zpx(20.))
            .px(zpx(16.))
            .flex()
            .flex_col()
            .items_center()
            .gap(zpx(8.))
            .child(
                div()
                    .size(zpx(42.))
                    .rounded(zpx(12.))
                    .bg(contact_card_bg(t))
                    .border_1()
                    .border_color(contact_card_border(t))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c(t.text_faint))
                    .child(icon.el(zpx(18.))),
            )
            .child(
                div()
                    .pt(zpx(2.))
                    .text_size(zpx(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .text_center()
                    .child(title),
            )
            .child(
                div()
                    .max_w(zpx(248.))
                    .text_size(zpx(12.))
                    .line_height(zpx(16.5))
                    .text_color(c(t.text_muted))
                    .text_center()
                    .child(hint),
            )
            .when_some(view_all, |d, (count, history_id)| {
                d.child(
                    div()
                        .id("dm-shared-view-all-empty")
                        .role(gpui::Role::Button)
                        .aria_label("View all shared items")
                        .focusable()
                        .tab_stop(true)
                        .mt(zpx(6.))
                        .h(zpx(28.))
                        .px(zpx(14.))
                        .rounded_full()
                        .bg(contact_card_bg(t))
                        .border_1()
                        .border_color(contact_card_border(t))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .tabular_figures()
                        .text_size(zpx(11.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .hover_fade(c(t.hover), None)
                        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                        .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                        .child(format!("View all ({count})"))
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            if this.dm_shared_open()
                                && let Some(h) = this
                                    .dm_history
                                    .as_mut()
                                    .filter(|h| h.input.entity_id() == history_id)
                            {
                                let animate = !event.is_keyboard() && !cx.reduce_motion();
                                h.expanded = true;
                                h.select_filter(Filter::All, Instant::now(), animate);
                                cx.notify();
                            }
                        })),
                )
            })
            .into_any_element()
    }

    fn render_dm_shared_query_empty(
        &self,
        input: Entity<InputState>,
        query: &str,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = if query.chars().count() > 28 {
            let cut: String = query.chars().take(28).collect();
            format!("{cut}…")
        } else {
            query.to_string()
        };
        div()
            .w_full()
            .py(zpx(40.))
            .px(zpx(16.))
            .flex()
            .flex_col()
            .items_center()
            .gap(zpx(10.))
            .child(
                div()
                    .size(zpx(42.))
                    .rounded(zpx(12.))
                    .bg(contact_card_bg(t))
                    .border_1()
                    .border_color(contact_card_border(t))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c(t.text_faint))
                    .child(Icon::Search.el(zpx(17.))),
            )
            .child(
                div()
                    .text_size(zpx(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .text_center()
                    .child(format!("No matches for “{shown}”")),
            )
            .child(
                div()
                    .id("dm-shared-empty-reset")
                    .role(gpui::Role::Button)
                    .aria_label("Clear filter")
                    .focusable()
                    .tab_stop(true)
                    .h(zpx(28.))
                    .px(zpx(14.))
                    .rounded_full()
                    .bg(contact_card_bg(t))
                    .border_1()
                    .border_color(contact_card_border(t))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(zpx(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c(t.text))
                    .hover_fade(c(t.hover), None)
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                    .child("Clear filter")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        input.update(cx, |s, cx| s.set_value("", window, cx));
                        if let Some(h) = this.dm_history.as_mut() {
                            h.query.clear();
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn history_button(
        &self,
        id: impl Into<gpui::SharedString>,
        label: impl Into<gpui::SharedString>,
        t: Tokens,
    ) -> gpui::Stateful<gpui::Div> {
        let key: gpui::SharedString = id.into();
        div()
            .id(key)
            .role(gpui::Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .flex()
            .items_center()
            .rounded(zpx(7.))
            .hover(|s| s.bg(c(t.hover)))
            .focus_visible(|s| s.bg(c(t.selected)))
    }

    fn dm_source_button(
        &self,
        hit: &Hit,
        key: &str,
        group: &str,
        floating: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let source_hit = hit.clone();
        let label = format!("Show {} in chat", hit.label);
        let tip_label = "Show in chat".to_string();
        let group_name = group.to_string();
        div()
            .id(format!("dm-shared-source-{key}"))
            .role(gpui::Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .flex_none()
            .size(zpx(24.))
            .rounded(zpx(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .map(|d| {
                if floating {
                    d.bg(c(t.floating).opacity(0.92))
                        .border_1()
                        .border_color(c(t.border))
                        .shadow(elevation_control(t))
                        .text_color(c(t.text))
                } else {
                    d.text_color(c(t.text_muted))
                        .hover(|s| s.text_color(c(t.text)))
                }
            })
            .opacity(0.)
            .group_hover(group_name, |s| s.opacity(1.))
            .focus_visible(|s| s.opacity(1.).shadow(super::controls::settings_focus_outline(t)))
            .hover_fade(c(t.hover), None)
            .active(|s| s.opacity(crate::style::PRESS_OPACITY))
            .keel_tooltip(move |_, cx| {
                cx.new(|_| super::tooltip::Tip::new(tip_label.clone(), t)).into()
            })
            .child(Icon::Comment.el(zpx(12.5)))
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                cx.stop_propagation();
                this.show_dm_hit_in_chat(&source_hit, w, cx)
            }))
    }

    fn dm_media_thumb(&self, hit: &Hit, p: &str, cover: bool) -> AnyElement {
        let size = 280. * crate::style::zoom();
        let Some(path) = self.asset_image_path(hit, p) else {
            return Icon::Image.el(zpx(18.)).into_any_element();
        };
        gpui::img(crate::thumbs::source(path, size, size, cover))
            .size_full()
            .object_fit(if cover {
                gpui::ObjectFit::Cover
            } else {
                gpui::ObjectFit::Contain
            })
            .with_fallback(|| Icon::Image.el(zpx(18.)).into_any_element())
            .into_any_element()
    }

    /// Tight, captionless 3-column square gallery (Apple Messages / Telegram / WhatsApp style).
    /// SVGs always render with `Contain` + soft framing so illustrations never crop.
    fn render_dm_photo_wall(
        &self,
        hits: &[Hit],
        base_ix: usize,
        side: f32,
        in_card: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut wall = div().w_full().flex().flex_col().gap(zpx(4.));
        for (row_ix, chunk) in hits.chunks(3).enumerate() {
            let mut row = div().w_full().flex().flex_row().gap(zpx(4.));
            for (col_ix, hit) in chunk.iter().enumerate() {
                row = row.child(self.dm_photo_cell(
                    hit.clone(),
                    base_ix + row_ix * 3 + col_ix,
                    side,
                    in_card,
                    t,
                    cx,
                ));
            }
            wall = wall.child(row);
        }
        wall.into_any_element()
    }

    fn dm_photo_cell(
        &self,
        hit: Hit,
        i: usize,
        side: f32,
        in_card: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(asset) = hit.asset.as_ref() else {
            return div().into_any_element();
        };
        let key = format!("{}:{}:{i}", hit.message, hit.row);
        let group = format!("dm-photo-{key}");
        let source = self.dm_source_button(&hit, &key, &group, true, t, cx);
        let is_svg = is_svg_hit(&hit);
        let is_video = matches!(asset, Asset::Video { .. });
        let paths = asset.paths();
        let album_count = match asset {
            Asset::Images(v) if v.len() > 1 => Some(v.len()),
            _ => None,
        };
        let open_hit = hit.clone();
        let content: AnyElement = match asset {
            Asset::Video {
                poster: Some(p), ..
            } => div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(self.dm_media_thumb(&hit, p, true))
                .child(
                    div()
                        .absolute()
                        .size(zpx(26.))
                        .rounded_full()
                        .bg(gpui::black().opacity(0.56))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(gpui::white())
                        .child(Icon::Play.el(zpx(12.))),
                )
                .into_any_element(),
            Asset::Video { .. } => Icon::Play.el(zpx(20.)).text_color(c(t.text_muted)).into_any_element(),
            Asset::Svg(p) => div()
                .size_full()
                .p(zpx(8.))
                .flex()
                .items_center()
                .justify_center()
                .child(self.dm_media_thumb(&hit, p, false))
                .into_any_element(),
            Asset::Images(v) => {
                let first = &v[0];
                if is_svg {
                    div()
                        .size_full()
                        .p(zpx(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(self.dm_media_thumb(&hit, first, false))
                        .into_any_element()
                } else {
                    self.dm_media_thumb(&hit, first, true)
                }
            }
            _ => paths
                .first()
                .map(|p| self.dm_media_thumb(&hit, p, !is_svg))
                .unwrap_or_else(|| Icon::Image.el(zpx(18.)).into_any_element()),
        };

        let tip_label = hit.label.clone();
        let aria = format!(
            "{} {}",
            if is_video { "Play in chat" } else { "Open" },
            hit.label
        );
        let cell_bg = if in_card {
            if super::controls::is_dark(t) {
                c(t.window)
            } else {
                c(t.surface)
            }
        } else {
            contact_card_bg(t)
        };
        div()
            .group(group)
            .relative()
            .size(zpx(side))
            .flex_none()
            .rounded(zpx(7.))
            .bg(cell_bg)
            .border_1()
            .border_color(contact_card_border(t))
            .overflow_hidden()
            .child(
                div()
                    .id(format!("dm-media-{key}"))
                    .role(gpui::Role::Button)
                    .aria_label(aria)
                    .focusable()
                    .tab_stop(true)
                    .size_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .hover(|s| s.opacity(0.9))
                    .active(|s| s.opacity(0.8))
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| super::tooltip::Tip::new(tip_label.clone(), t)).into()
                    })
                    .child(content)
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.open_dm_asset(&open_hit, 0, w, cx)
                    })),
            )
            .when_some(album_count, |d, n| {
                d.child(
                    div()
                        .absolute()
                        .bottom(zpx(5.))
                        .right(zpx(5.))
                        .h(zpx(16.))
                        .px(zpx(4.5))
                        .rounded(zpx(4.))
                        .bg(gpui::black().opacity(0.6))
                        .flex()
                        .items_center()
                        .tabular_figures()
                        .text_size(zpx(9.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .child(n.to_string()),
                )
            })
            .when(is_svg && album_count.is_none(), |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom(zpx(5.))
                        .left(zpx(5.))
                        .h(zpx(15.))
                        .px(zpx(4.))
                        .rounded(zpx(3.5))
                        .bg(gpui::black().opacity(0.56))
                        .flex()
                        .items_center()
                        .text_size(zpx(9.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .child("SVG"),
                )
            })
            .child(div().absolute().top(zpx(4.)).right(zpx(4.)).child(source))
            .into_any_element()
    }

    /// Clean 2-column square tiles for 3D scenes with subtle label & scene opener.
    fn render_dm_model_grid(
        &self,
        hits: &[Hit],
        base_ix: usize,
        side: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut grid = div().w_full().flex().flex_col().gap(zpx(10.));
        for (row_ix, chunk) in hits.chunks(2).enumerate() {
            let mut row = div().w_full().flex().flex_row().gap(zpx(8.));
            for (col_ix, hit) in chunk.iter().enumerate() {
                row = row.child(self.dm_model_tile(
                    hit.clone(),
                    base_ix + row_ix * 2 + col_ix,
                    side,
                    t,
                    cx,
                ));
            }
            grid = grid.child(row);
        }
        grid.into_any_element()
    }

    fn dm_model_tile(
        &self,
        hit: Hit,
        i: usize,
        side: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(Asset::Scene(path)) = hit.asset.as_ref() else {
            return self.dm_photo_cell(hit, i, side, false, t, cx);
        };
        let key = format!("{}:{}:{i}", hit.message, hit.row);
        let group = format!("dm-model-{key}");
        let is_saved = Path::new(path)
            .parent()
            .is_some_and(keel_proto::modeling::is_saved_revision);
        let open_label = if is_saved {
            "Saved scene"
        } else {
            "Current scene"
        };
        let scene_hit = hit.clone();
        let scene_path = path.clone();
        let source = self.dm_source_button(&hit, &key, &group, true, t, cx);

        div()
            .group(group)
            .w(zpx(side))
            .flex_none()
            .flex()
            .flex_col()
            .gap(zpx(4.))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(zpx((side * 0.85).round().clamp(96., 156.)))
                    .rounded(zpx(8.))
                    .bg(c(t.surface))
                    .overflow_hidden()
                    .child(
                        div()
                            .id(format!("dm-scene-{key}"))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Open {} {}", open_label, hit.label))
                            .focusable()
                            .tab_stop(true)
                            .size_full()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.opacity(0.9))
                            .active(|s| s.opacity(0.8))
                            .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                            .child(self.dm_media_thumb(&hit, path, false))
                            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                if this.dm_asset_current(&scene_hit) {
                                    this.open_inline_model(scene_path.clone().into(), w, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom(zpx(6.))
                            .left(zpx(6.))
                            .h(zpx(16.))
                            .px(zpx(5.))
                            .rounded(zpx(4.))
                            .bg(gpui::black().opacity(0.58))
                            .flex()
                            .items_center()
                            .text_size(zpx(9.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(gpui::white())
                            .child("3D"),
                    )
                    .child(div().absolute().top(zpx(5.)).right(zpx(5.)).child(source)),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(zpx(1.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(zpx(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text))
                            .child(hit.label.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(zpx(10.5))
                            .text_color(c(t.text_muted))
                            .child(open_label),
                    ),
            )
            .into_any_element()
    }

    /// Grouped inset card rows for files and links inside the drilled-in Shared gallery.
    fn render_dm_grouped_rows(
        &self,
        hits: &[Hit],
        base_ix: usize,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let divider = contact_card_divider(t);
        let mut col = div()
            .w_full()
            .rounded(crate::style::r_lg())
            .bg(contact_card_bg(t))
            .border_1()
            .border_color(contact_card_border(t))
            .overflow_hidden()
            .flex()
            .flex_col();
        for (i, hit) in hits.iter().enumerate() {
            if i > 0 {
                col = col.child(div().mx(zpx(12.)).h(gpui::px(1.)).bg(divider));
            }
            col = col.child(self.dm_flat_row(hit.clone(), base_ix + i, t, cx));
        }
        col.into_any_element()
    }

    fn dm_flat_row(&self, hit: Hit, i: usize, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let Some(asset) = hit.asset.as_ref() else {
            return div().into_any_element();
        };
        let link = matches!(asset, Asset::Link(_));
        let is_frame = matches!(asset, Asset::Frame(_));
        let key = format!("{}:{}:{i}", hit.message, hit.row);
        let group = format!("dm-flat-row-{key}");
        let date = day_label(
            self.doc_views
                .get(&hit.message)
                .and_then(|v| v["created_at"].as_i64()),
        );
        let (icon, tint) = if link {
            (Icon::Globe, c(t.success))
        } else {
            let path = asset.paths().first().map(String::as_str).unwrap_or(&hit.label);
            file_kind_visual(path, is_frame, t)
        };
        let meta = if let Asset::Link(raw) = asset {
            let host = display_host(raw);
            if date == "Date unavailable" {
                host
            } else {
                format!("{host} · {date}")
            }
        } else {
            file_meta_label(asset, &hit.label, &date)
        };
        let open_hit = hit.clone();
        let source = self.dm_source_button(&hit, &key, &group, false, t, cx);
        div()
            .id(format!("dm-shared-row-wrap-{key}"))
            .group(group)
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .pr(zpx(8.))
            .hover_fade(c(t.hover), None)
            .child(
                div()
                    .id(format!("dm-shared-file-{key}"))
                    .role(gpui::Role::Button)
                    .aria_label(format!(
                        "Open {} {}",
                        if link { "link" } else { "file" },
                        hit.label
                    ))
                    .focusable()
                    .tab_stop(true)
                    .flex_1()
                    .min_w_0()
                    .pl(zpx(12.))
                    .pr(zpx(6.))
                    .py(zpx(9.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(10.))
                    .cursor_pointer()
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                    .child(
                        div()
                            .size(zpx(32.))
                            .flex_none()
                            .rounded(zpx(8.))
                            .bg(tint.opacity(0.12))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(tint)
                            .child(icon.el(zpx(15.))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(zpx(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zpx(12.5))
                                    .line_height(zpx(16.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .child(hit.label.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zpx(11.))
                                    .line_height(zpx(14.5))
                                    .text_color(c(t.text_muted))
                                    .child(meta),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.open_dm_asset(&open_hit, 0, w, cx)
                    })),
            )
            .child(source)
            .when(link, |d| {
                d.child(
                    div()
                        .flex_none()
                        .pl(zpx(2.))
                        .pr(zpx(4.))
                        .text_color(c(t.text_faint))
                        .child(Icon::ArrowUpRight.el(zpx(12.))),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(message: &str, role: &str, block: Block) -> TranscriptRowItem {
        TranscriptRowItem {
            message_id: message.into(),
            role: role.into(),
            block,
            born: std::time::Instant::now(),
            enter: None,
            leaving: None,
            activity_paint: None,
        }
    }
    #[test]
    fn late_unicode_match_keeps_original_glyphs() {
        assert!(
            excerpt(&format!("{}  CAFÉ 🪴", "abc ".repeat(70)), "café")
                .unwrap()
                .contains("CAFÉ")
        );
        assert!(excerpt("hello", "not here").is_none());
    }
    #[test]
    fn work_previews_are_one_album_with_true_order_and_overflow() {
        let paths = (0..8).map(|i| format!("shot-{i}.png")).collect::<Vec<_>>();
        let rows = [row(
            "m",
            "assistant",
            Block::Shots {
                id: "m#tools-dm-previews".into(),
                paths: paths.clone(),
            },
        )];
        let hits = collect(&rows, true, "");
        assert_eq!(hits.len(), 1);
        let Some(Asset::Images(v)) = &hits[0].asset else {
            panic!("expected album");
        };
        assert_eq!(v, &paths);
        assert_eq!(&v[3], "shot-3.png");
        assert_eq!(v.len().saturating_sub(3), 5);
        assert_eq!(&hits[0].row, "m#tools-dm-previews");
    }
    #[test]
    fn each_occurrence_preserves_its_own_origin_even_for_same_filename() {
        let mk = |msg: &str, id: &str| {
            row(
                msg,
                "user",
                Block::UserMessage {
                    id: id.into(),
                    text: "Photo".into(),
                    blocks: vec![Block::Images {
                        id: "attachment".into(),
                        items: vec![crate::markdown::ImageRef {
                            name: "Sky".into(),
                            path: Some("sky.png".into()),
                        }],
                    }],
                },
            )
        };
        let rows = [mk("first", "caption-1"), mk("second", "caption-2")];
        let hits = collect(&rows, true, "sky");
        assert_eq!(
            hits.iter()
                .map(|h| (&*h.message, &*h.row))
                .collect::<Vec<_>>(),
            [("second", "caption-2"), ("first", "caption-1")]
        );
        assert_eq!(collect(&rows, false, "photo").len(), 2);
        assert_eq!(collect(&rows, false, "sky").len(), 2);
    }
    #[test]
    fn poster_is_not_an_immutable_scene_asset() {
        let rows = [row(
            "m",
            "assistant",
            Block::Rich {
                id: "scene".into(),
                spec: std::sync::Arc::new(
                    serde_json::json!({"component":"model","title":"House","path":"poster.png"}),
                ),
            },
        )];
        let hits = collect(&rows, true, "3d");
        assert_eq!(hits[0].label, "House");
        assert!(matches!(&hits[0].asset,Some(Asset::Scene(path)) if path=="poster.png"));
        assert_eq!(collect(&rows, false, "house")[0].row, "scene");
    }
    #[test]
    fn search_indexes_visible_error_and_card_but_not_hidden_json() {
        let err = || Block::Paragraph {
            id: "err".into(),
            content: "Attachment failed to upload".into(),
            spans: vec![],
        };
        let rows = [
            row("1", "error", err()),
            row("2", "tool", err()),
            row(
                "3",
                "assistant",
                Block::Choices {
                    id: "pick".into(),
                    choices: crate::choices::Choices {
                        options: vec!["Continue tomorrow".into()],
                        recommended: None,
                    },
                },
            ),
            row(
                "4",
                "assistant",
                Block::Rich {
                    id: "movie".into(),
                    spec: std::sync::Arc::new(
                        serde_json::json!({"component":"video","title":"A short film","debug":"secret tool output","path":"/private/file.mov"}),
                    ),
                },
            ),
        ];
        assert_eq!(collect(&rows, false, "failed").len(), 1);
        assert_eq!(collect(&rows, false, "tomorrow")[0].row, "pick");
        assert_eq!(collect(&rows, false, "short film")[0].row, "movie");
        assert!(collect(&rows, false, "secret").is_empty());
        assert!(collect(&rows, false, "/private").is_empty());
        assert!(collect(&rows, false, "").is_empty());
    }
    #[test]
    fn shared_links_only_come_from_rendered_web_spans() {
        let span = |link: &str| crate::markdown::InlineSpan {
            range: 0..5,
            style: Default::default(),
            link: Some(link.into()),
            frame_link: None,
        };
        let links = vec![
            span("https://example.test/guide"),
            span("file:///secret"),
            span("javascript:alert(1)"),
        ];
        let rows = [
            row(
                "m",
                "assistant",
                Block::Paragraph {
                    id: "url".into(),
                    content: "Guide".into(),
                    spans: links,
                },
            ),
            row(
                "x",
                "tool",
                Block::Paragraph {
                    id: "hidden".into(),
                    content: "Guide".into(),
                    spans: vec![span("https://hidden.test")],
                },
            ),
        ];
        let hits = collect(&rows, true, "");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].label, "Guide");
        assert!(Filter::Links.includes(hits[0].asset.as_ref().unwrap()));
    }
    #[test]
    fn shared_filter_paint_is_fast_and_accumulates_no_stale_tabs() {
        let now = Instant::now();
        let first = SharedFilterMotion {
            at: now,
            from_pills: Filter::All.pills(),
            from_opacity: 0.86,
        };
        let mid = first.sample(now + Duration::from_millis(25), Filter::Media);
        assert!(mid.moving);
        assert!(mid.pills[Filter::Media.ix()] > 0. && mid.pills[Filter::Media.ix()] < 1.);
        assert!(mid.opacity > 0.86 && mid.drop < 2.);
        let retargeted = SharedFilterMotion {
            at: now + Duration::from_millis(25),
            from_pills: mid.pills,
            from_opacity: mid.opacity,
        };
        let restart = retargeted.sample(retargeted.at, Filter::Files);
        assert_eq!(restart.pills, mid.pills);
        let settled = retargeted.sample(retargeted.at + SHARED_FILTER_BODY, Filter::Files);
        assert!(!settled.moving);
        assert_eq!(settled.pills, Filter::Files.pills());
        assert_eq!(settled.opacity, 1.);
        assert_eq!(settled.drop, 0.);
    }

    #[test]
    fn shared_filter_keyboard_nav_can_reach_every_category() {
        assert_eq!(Filter::All.from_nav_key("left").map(Filter::ix), Some(4));
        assert_eq!(Filter::Links.from_nav_key("right").map(Filter::ix), Some(0));
        assert_eq!(Filter::Media.from_nav_key("end").map(Filter::ix), Some(4));
        assert_eq!(Filter::Links.from_nav_key("home").map(Filter::ix), Some(0));
        assert_eq!(Filter::All.from_nav_key("escape").map(Filter::ix), None);
    }

    #[test]
    fn file_filter_distinguishes_svg_model_and_documents() {
        assert!(Filter::Media.includes(&file_asset("pelican.SVG")));
        assert!(!Filter::Files.includes(&file_asset("pelican.jpg")));
        assert!(Filter::Files.includes(&file_asset("brief.pdf")));
        assert!(Filter::Models.includes(&Asset::Scene("poster.png".into())));
        assert!(!Filter::Media.includes(&Asset::Scene("poster.png".into())));
    }

    #[test]
    fn svg_hit_detection_checks_label_and_path() {
        let by_label = Hit {
            owner: None,
            row: "r".into(),
            message: "m".into(),
            label: "pelican-on-a-bicycle.svg".into(),
            kind: "Image",
            asset: Some(Asset::Images(vec!["preview.png".into()])),
        };
        assert!(is_svg_hit(&by_label));
        let raster = Hit {
            label: "photo.png".into(),
            ..by_label.clone()
        };
        assert!(!is_svg_hit(&raster));
    }
}
