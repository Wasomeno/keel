//! Skills workspace: browse, filter,
//! toggling, adding, and inspecting agent skills.

use crate::view::tooltip::TooltipExt;
use gpui::{
    AnimationExt, AnyElement, ClickEvent, Context, ElementId, IntoElement, SpringAnimation,
    UniformListScrollHandle, div, prelude::*,
};
use keel_theme::Tokens;

use super::controls::{
    ButtonKind, button, icon_button, open_browser_url, reveal_in_finder, toggle,
};
use super::{KeelWindow, settings::MemoryTab};
use crate::hover_fade::{
    HoverFadeExt, hover_nav_icon, hover_nudge, reveal_on_hover, tab_underline,
};
use crate::icons::Icon;
use crate::style::{CONTROL_H, KeelStyled, MONO, ROW_MIN_H, c, r_lg, r_md, r_sm, zpx};

/// One skill as `list_skills` reports it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SkillRow {
    pub name: String,
    pub description: String,
    pub insert: String,
    pub scope: String,
    pub path: String,
    pub enabled: bool,
    pub manual_only: bool,
    pub removable: bool,
    pub collection: String,
    pub author: String,
    pub source_url: String,
}

impl SkillRow {
    pub(crate) fn parse(v: &serde_json::Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Self {
            name: s("name"),
            description: s("description"),
            insert: s("insert"),
            scope: s("scope"),
            path: s("path"),
            enabled: v["enabled"].as_bool().unwrap_or(false),
            manual_only: v["manual_only"].as_bool().unwrap_or(false),
            removable: v["removable"].as_bool().unwrap_or(false),
            collection: s("collection"),
            author: s("author"),
            source_url: s("source_url"),
        }
    }
}

/// Status filter for skills list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SkillStatusFilter {
    All,
    Enabled,
    Disabled,
}

/// Top-level mode inside Settings → Skills.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SkillsViewMode {
    #[default]
    Installed,
    Discover,
}

/// One entry in the curated remote skills catalog.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct CatalogSkillRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub author: String,
    pub category: String,
    pub trending: bool,
    pub repo: String,
    pub branch: String,
    pub path: String,
    pub source_url: String,
    pub commit: String,
    pub tldr: String,
    pub when_to_use: Vec<String>,
    pub installed: bool,
    pub installed_path: Option<String>,
    pub update_available: bool,
    pub avatar_path: Option<String>,
}

impl CatalogSkillRow {
    pub(crate) fn parse(v: &serde_json::Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let when_to_use = v["when_to_use"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::trim))
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            id: s("id"),
            name: s("name"),
            description: s("description"),
            author: s("author"),
            category: s("category"),
            trending: v["trending"].as_bool().unwrap_or(false),
            repo: s("repo"),
            branch: s("branch"),
            path: s("path"),
            source_url: s("source_url"),
            commit: s("commit"),
            tldr: s("tldr"),
            when_to_use,
            installed: v["installed"].as_bool().unwrap_or(false),
            installed_path: v["installed_path"].as_str().map(str::to_string),
            update_available: v["update_available"].as_bool().unwrap_or(false),
            avatar_path: v["avatar_path"].as_str().map(str::to_string),
        }
    }

    pub(crate) fn git_ref(&self) -> &str {
        if !self.commit.is_empty() {
            &self.commit
        } else if !self.branch.is_empty() {
            &self.branch
        } else {
            "main"
        }
    }

    pub(crate) fn to_entry_json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "author": self.author,
            "category": self.category,
            "trending": self.trending,
            "repo": self.repo,
            "branch": self.branch,
            "path": self.path,
            "source_url": self.source_url,
            "commit": self.commit,
        })
    }
}

/// Open/close edge tracking for a Filter trigger: each flip bumps `flips`, which
/// keys the trigger's one-shot chevron turn and highlight fade.
#[derive(Clone, Copy, Debug, Default)]
pub struct TriggerTurn {
    seen_open: bool,
    pub flips: u64,
}

impl TriggerTurn {
    /// Record this frame's `open`; returns the current flip generation.
    pub fn sync(&mut self, open: bool) -> u64 {
        if self.seen_open != open {
            self.seen_open = open;
            self.flips += 1;
        }
        self.flips
    }
}

/// Where an added skill is about to be copied, or a delete/replace still to confirm.
#[derive(Clone)]
pub(super) enum SkillConfirm {
    Replace {
        source: String,
        dest: String,
        name: String,
    },
    Remove {
        path: String,
        name: String,
    },
}

/// Skills workspace state.
pub(super) struct SkillsPage {
    pub view_mode: SkillsViewMode,
    pub transition: Option<(u64, bool)>,
    pub load_gen: u64,
    pub rows: Option<Result<Vec<SkillRow>, String>>,
    pub added: Option<(String, String)>,
    pub notice: Option<String>,
    pub confirm: Option<SkillConfirm>,
    pub confirm_gen: u64,
    pub confirm_leaving: Option<(u64, SkillConfirm)>,
    pub row_errors: std::collections::HashMap<String, String>,
    pub list_scroll: UniformListScrollHandle,
    pub author_filter: Option<String>,
    pub status_filter: SkillStatusFilter,
    pub filter_epoch: u64,
    pub expanded_skill: Option<String>,
    pub expanded_content: std::collections::HashMap<String, String>,
    pub modal_skill: Option<SkillRow>,
    pub modal_leaving: Option<(u64, SkillRow)>,
    pub modal_scroll: gpui::ScrollHandle,
    /// The creator filter menu next to the search.
    pub creator_menu_open: bool,
    pub creator_btn_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    // Discover catalog state (stale-while-revalidate client refresh).
    pub catalog_gen: u64,
    pub catalog_rows: Option<Result<Vec<CatalogSkillRow>, String>>,
    pub catalog_source: String,
    pub catalog_refreshing: bool,
    pub catalog_warning: Option<String>,
    pub catalog_list_scroll: UniformListScrollHandle,
    pub catalog_scroll: gpui::ScrollHandle,
    pub installed_scroll: gpui::ScrollHandle,
    pub installed_usage_filter: Option<String>,
    pub category_filter: Option<String>,
    pub category_menu_open: bool,
    pub catalog_author_filter: Option<String>,
    pub catalog_filter_menu_open: bool,
    pub catalog_filter_btn_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    pub catalog_filter_turn: TriggerTurn,
    pub creator_filter_turn: TriggerTurn,
    pub installing: std::collections::HashSet<String>,
    pub install_errors: std::collections::HashMap<String, String>,
    pub modal_catalog: Option<CatalogSkillRow>,
    pub modal_catalog_leaving: Option<(u64, CatalogSkillRow)>,
    pub catalog_readmes: std::collections::HashMap<String, Result<String, String>>,
    pub catalog_readme_loading: std::collections::HashSet<String>,
    /// Cached GitHub creator avatar PNGs keyed by lowercase repo owner.
    pub catalog_avatars: std::collections::HashMap<String, std::path::PathBuf>,
    pub catalog_avatars_fetching: bool,
    /// Inline detail page navigation transition (forward = into detail, back = to list).
    pub detail_nav_gen: u64,
    pub detail_nav_forward: bool,
    pub detail_nav_at: Option<std::time::Instant>,
    /// Override for whether the raw `SKILL.md` block is expanded on the open detail page.
    /// `None` auto-collapses when curated `tldr` / `when_to_use` is present and auto-expands otherwise.
    pub detail_instructions_open: Option<bool>,
    pub detail_instructions_gen: u64,
    pub detail_instructions_at: Option<std::time::Instant>,
    /// In the Skills master-detail inspector, whether `SKILL.md` shows raw source with line numbers.
    pub detail_code_view: bool,
    /// Tab switch & filter settle transitions (Emil directional crossfade + subtle rise).
    pub tab_nav_gen: u64,
    pub tab_nav_forward: bool,
    pub tab_nav_at: Option<std::time::Instant>,
    pub filter_at: Option<std::time::Instant>,
    pub filter_forward: bool,
}

impl Default for SkillsPage {
    fn default() -> Self {
        Self {
            view_mode: SkillsViewMode::Installed,
            transition: None,
            load_gen: 0,
            rows: None,
            added: None,
            notice: None,
            confirm: None,
            confirm_gen: 0,
            confirm_leaving: None,
            row_errors: std::collections::HashMap::new(),
            list_scroll: UniformListScrollHandle::new(),
            author_filter: None,
            status_filter: SkillStatusFilter::All,
            filter_epoch: 0,
            expanded_skill: None,
            expanded_content: std::collections::HashMap::new(),
            modal_skill: None,
            modal_leaving: None,
            modal_scroll: gpui::ScrollHandle::default(),
            creator_menu_open: false,
            creator_btn_bounds: Default::default(),
            catalog_gen: 0,
            catalog_rows: None,
            catalog_source: String::new(),
            catalog_refreshing: false,
            catalog_warning: None,
            catalog_list_scroll: UniformListScrollHandle::new(),
            catalog_scroll: gpui::ScrollHandle::default(),
            installed_scroll: gpui::ScrollHandle::default(),
            installed_usage_filter: None,
            category_filter: None,
            category_menu_open: false,
            catalog_author_filter: None,
            catalog_filter_menu_open: false,
            catalog_filter_btn_bounds: Default::default(),
            catalog_filter_turn: TriggerTurn::default(),
            creator_filter_turn: TriggerTurn::default(),
            installing: std::collections::HashSet::new(),
            install_errors: std::collections::HashMap::new(),
            modal_catalog: None,
            modal_catalog_leaving: None,
            catalog_readmes: std::collections::HashMap::new(),
            catalog_readme_loading: std::collections::HashSet::new(),
            catalog_avatars: std::collections::HashMap::new(),
            catalog_avatars_fetching: false,
            detail_nav_gen: 0,
            detail_nav_forward: true,
            detail_nav_at: None,
            detail_instructions_open: None,
            detail_instructions_gen: 0,
            detail_instructions_at: None,
            detail_code_view: false,
            tab_nav_gen: 0,
            tab_nav_forward: true,
            tab_nav_at: None,
            filter_at: None,
            filter_forward: true,
        }
    }
}

impl KeelWindow {
    pub(in crate::view) fn load_skills(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.skills.load_gen += 1;
        let ticket = self.skills.load_gen;
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "list_skills",
                    serde_json::json!({ "cwd": serde_json::Value::Null }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.skills.load_gen != ticket {
                    return;
                }
                this.skills.rows = Some(match res {
                    Ok(v) => {
                        let parsed: Vec<SkillRow> = v["skills"]
                            .as_array()
                            .map(|rows| {
                                rows.iter()
                                    .map(SkillRow::parse)
                                    .filter(|r| r.scope != "project")
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut missing_repos: Vec<String> = Vec::new();
                        for r in &parsed {
                            if let Some(repo) = installed_skill_repo(r) {
                                if let Some((owner, _)) = repo.split_once('/') {
                                    let key = owner.to_ascii_lowercase();
                                    if !this.skills.catalog_avatars.contains_key(&key) {
                                        missing_repos.push(repo);
                                    }
                                }
                            }
                        }
                        if !missing_repos.is_empty() && !this.skills.catalog_avatars_fetching {
                            this.prefetch_catalog_avatars(missing_repos, cx);
                        }
                        if let Some(open) = this.skills.modal_skill.as_mut() {
                            if let Some(updated) = parsed.iter().find(|r| r.path == open.path) {
                                *open = updated.clone();
                            }
                        }
                        Ok(parsed)
                    }
                    Err(err) => Err(err),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::view) fn open_skills(&mut self, cx: &mut Context<Self>) {
        self.enter_main_page(crate::view::main_route::MainPage::Skills);
        self.skills.notice = None;
        self.skills.confirm = None;
        self.skills.added = None;
        self.skills.author_filter = None;
        self.skills.installed_usage_filter = None;
        self.skills.category_filter = None;
        self.skills.catalog_author_filter = None;
        self.skills.catalog_filter_menu_open = false;
        self.skills.status_filter = SkillStatusFilter::All;
        self.skills.filter_epoch = 0;
        self.skills.expanded_skill = None;
        self.skills.modal_skill = None;
        self.skills.modal_leaving = None;
        self.skills.modal_catalog = None;
        self.skills.modal_catalog_leaving = None;
        self.skills.detail_nav_at = None;
        self.skills.detail_instructions_open = None;
        self.skills.detail_instructions_at = None;
        self.skills
            .installed_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        self.skills
            .catalog_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        self.load_skills(cx);
        self.load_catalog(false, cx);
        cx.notify();
    }

    /// Stale-while-revalidate catalog load: paints cached/bundled skills right away
    /// when `catalog_rows` is empty, then refreshes from `skills.json` if stale
    /// (or always when `force` is true).
    pub(in crate::view) fn load_catalog(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.client.is_none() {
            return;
        }
        if !force && self.skills.catalog_rows.is_none() {
            self.load_catalog_request(false, true, cx);
        }
        self.skills.catalog_refreshing = true;
        if force {
            self.skills.catalog_warning = None;
        }
        cx.notify();
        self.load_catalog_request(force, false, cx);
    }

    /// Re-reads the local disk cache / bundled snapshot and re-checks installed
    /// status without hitting the network.
    pub(in crate::view) fn load_catalog_cache_only(&mut self, cx: &mut Context<Self>) {
        self.load_catalog_request(false, true, cx);
    }

    fn load_catalog_request(&mut self, force: bool, cache_only: bool, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.skills.catalog_gen += 1;
        let ticket = self.skills.catalog_gen;
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "browse_skills",
                    serde_json::json!({ "force": force, "cache_only": cache_only }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                // Allow a later network response to overwrite an earlier cache_only
                // paint, while dropping responses older than the latest non-cache ticket.
                if !cache_only && this.skills.catalog_gen != ticket {
                    return;
                }
                if !cache_only {
                    this.skills.catalog_refreshing = false;
                }
                match res {
                    Ok(v) => {
                        let parsed: Vec<CatalogSkillRow> = v["skills"]
                            .as_array()
                            .map(|rows| rows.iter().map(CatalogSkillRow::parse).collect())
                            .unwrap_or_default();
                        this.skills.catalog_source =
                            v["source"].as_str().unwrap_or_default().to_string();
                        this.skills.catalog_warning = if force {
                            v["warning"].as_str().map(str::to_string)
                        } else {
                            None
                        };
                        // Seed cached avatar paths returned by browse_skills and
                        // prefetch any missing GitHub creator logos in the background.
                        let mut missing_repos: Vec<String> = Vec::new();
                        for s in &parsed {
                            if let Some((owner, _)) = s.repo.split_once('/') {
                                let key = owner.to_ascii_lowercase();
                                if let Some(ref p) = s.avatar_path {
                                    this.skills
                                        .catalog_avatars
                                        .insert(key, std::path::PathBuf::from(p));
                                } else if !this.skills.catalog_avatars.contains_key(&key) {
                                    missing_repos.push(s.repo.clone());
                                }
                            }
                        }
                        if !missing_repos.is_empty() && !this.skills.catalog_avatars_fetching {
                            this.prefetch_catalog_avatars(missing_repos, cx);
                        }
                        // Keep any open catalog modal synced with fresh installed flags.
                        if let Some(open) = this.skills.modal_catalog.as_mut() {
                            if let Some(updated) = parsed.iter().find(|s| s.id == open.id) {
                                *open = updated.clone();
                            }
                        }
                        this.skills.catalog_rows = Some(Ok(parsed));
                    }
                    Err(err) => {
                        if this.skills.catalog_rows.is_none() || force {
                            this.skills.catalog_rows = Some(Err(err));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn prefetch_catalog_avatars(&mut self, repos: Vec<String>, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.skills.catalog_avatars_fetching = true;
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "prefetch_skill_avatars",
                    serde_json::json!({ "repos": repos }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                this.skills.catalog_avatars_fetching = false;
                if let Ok(v) = res {
                    if let Some(map) = v["avatars"].as_object() {
                        for (owner, path_val) in map {
                            if let Some(p) = path_val.as_str() {
                                this.skills
                                    .catalog_avatars
                                    .insert(owner.clone(), std::path::PathBuf::from(p));
                            }
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(in crate::view) fn open_catalog_modal(
        &mut self,
        skill: &CatalogSkillRow,
        cx: &mut Context<Self>,
    ) {
        self.skills.modal_skill = None;
        self.skills.modal_leaving = None;
        self.skills.modal_catalog = Some(skill.clone());
        self.skills.modal_catalog_leaving = None;
        self.skills.creator_menu_open = false;
        self.skills.category_menu_open = false;
        self.skills.detail_nav_gen = self.skills.detail_nav_gen.wrapping_add(1);
        self.skills.detail_nav_forward = true;
        self.skills.detail_nav_at = Some(std::time::Instant::now());
        self.skills.detail_instructions_open = None;
        self.skills.detail_instructions_at = None;
        self.skills
            .modal_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        if !self.skills.catalog_readmes.contains_key(&skill.id)
            && !self.skills.catalog_readme_loading.contains(&skill.id)
        {
            self.fetch_catalog_readme(skill, cx);
        }
        cx.notify();
    }

    fn fetch_catalog_readme(&mut self, skill: &CatalogSkillRow, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let id = skill.id.clone();
        let repo = skill.repo.clone();
        let git_ref = skill.git_ref().to_string();
        let path = skill.path.clone();
        self.skills.catalog_readme_loading.insert(id.clone());
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "fetch_catalog_skill_readme",
                    serde_json::json!({ "repo": repo, "ref": git_ref, "path": path }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                this.skills.catalog_readme_loading.remove(&id);
                let entry = match res {
                    Ok(v) => Ok(v["content"].as_str().unwrap_or_default().to_string()),
                    Err(err) => Err(err),
                };
                this.skills.catalog_readmes.insert(id, entry);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::view) fn dismiss_catalog_modal(&mut self, cx: &mut Context<Self>) {
        if self.skills.modal_catalog.take().is_some() {
            self.skills.modal_catalog_leaving = None;
            self.skills.detail_nav_gen = self.skills.detail_nav_gen.wrapping_add(1);
            self.skills.detail_nav_forward = false;
            self.skills.detail_nav_at = Some(std::time::Instant::now());
            self.skills.detail_instructions_open = None;
            self.skills.detail_instructions_at = None;
            cx.notify();
        }
    }

    fn install_catalog_skill(
        &mut self,
        skill: CatalogSkillRow,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let id = skill.id.clone();
        if self.skills.installing.contains(&id) {
            return;
        }
        self.skills.installing.insert(id.clone());
        self.skills.install_errors.remove(&id);
        self.skills.notice = None;
        let payload = skill.to_entry_json();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "install_catalog_skill",
                    serde_json::json!({ "skill": payload, "replace": replace }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                this.skills.installing.remove(&id);
                match res {
                    Ok(_) => {
                        this.skills.install_errors.remove(&id);
                        this.skills.notice = None;
                        this.commands.clear();
                        this.load_skills(cx);
                        this.load_catalog_cache_only(cx);
                    }
                    Err(err) => {
                        let msg = if let Some(name) = err.strip_prefix("exists:") {
                            format!("“{name}” is already installed.")
                        } else {
                            err
                        };
                        this.skills.install_errors.insert(id, msg.clone());
                        this.skills.notice = Some(msg);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Select an installed skill in the split master-detail view.
    pub(in crate::view) fn select_installed_skill(
        &mut self,
        skill: &SkillRow,
        cx: &mut Context<Self>,
    ) {
        if self
            .skills
            .modal_skill
            .as_ref()
            .is_some_and(|p| p.path == skill.path)
        {
            return;
        }
        self.skills.modal_catalog = None;
        self.skills.modal_catalog_leaving = None;
        self.skills.modal_skill = Some(skill.clone());
        self.skills.modal_leaving = None;
        self.skills.expanded_skill = Some(skill.path.clone());
        self.skills.creator_menu_open = false;
        self.skills.category_menu_open = false;
        self.skills.detail_instructions_open = None;
        self.skills.detail_instructions_at = None;
        self.skills
            .modal_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        if !self.skills.expanded_content.contains_key(&skill.path) {
            let file = std::path::Path::new(&skill.path).join("SKILL.md");
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            self.skills
                .expanded_content
                .insert(skill.path.clone(), text);
        }
        cx.notify();
    }

    pub(in crate::view) fn open_skill_modal(&mut self, skill: &SkillRow, cx: &mut Context<Self>) {
        self.skills.modal_catalog = None;
        self.skills.modal_catalog_leaving = None;
        self.skills.modal_skill = Some(skill.clone());
        self.skills.modal_leaving = None;
        self.skills.expanded_skill = Some(skill.path.clone());
        self.skills.creator_menu_open = false;
        self.skills.category_menu_open = false;
        self.skills.detail_nav_gen = self.skills.detail_nav_gen.wrapping_add(1);
        self.skills.detail_nav_forward = true;
        self.skills.detail_nav_at = Some(std::time::Instant::now());
        self.skills.detail_instructions_open = None;
        self.skills.detail_instructions_at = None;
        self.skills
            .modal_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        if !self.skills.expanded_content.contains_key(&skill.path) {
            let file = std::path::Path::new(&skill.path).join("SKILL.md");
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            self.skills
                .expanded_content
                .insert(skill.path.clone(), text);
        }
        cx.notify();
    }

    pub(in crate::view) fn dismiss_skill_modal(&mut self, cx: &mut Context<Self>) {
        if self.skills.modal_skill.take().is_some() {
            self.skills.expanded_skill = None;
            self.skills.modal_leaving = None;
            self.skills.detail_nav_gen = self.skills.detail_nav_gen.wrapping_add(1);
            self.skills.detail_nav_forward = false;
            self.skills.detail_nav_at = Some(std::time::Instant::now());
            self.skills.detail_instructions_open = None;
            self.skills.detail_instructions_at = None;
            cx.notify();
        }
    }

    fn recent_skill_filter_nav(&self) -> bool {
        !self.reduced()
            && self
                .skills
                .filter_at
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(180))
    }

    fn recent_skill_instructions_toggle(&self) -> bool {
        !self.reduced()
            && self
                .skills
                .detail_instructions_at
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(200))
    }

    fn catalog_summary_for_installed(&self, skill: &SkillRow) -> Option<(String, Vec<String>)> {
        let Some(Ok(rows)) = self.skills.catalog_rows.as_ref() else {
            return None;
        };
        let found = rows.iter().find(|c| {
            c.installed_path.as_deref() == Some(skill.path.as_str())
                || c.name.eq_ignore_ascii_case(&skill.name)
                || (!skill.source_url.is_empty() && c.source_url == skill.source_url)
        })?;
        if found.tldr.trim().is_empty() && found.when_to_use.is_empty() {
            None
        } else {
            Some((found.tldr.trim().to_string(), found.when_to_use.clone()))
        }
    }

    #[allow(dead_code)]
    fn catalog_tldr_map(&self) -> std::collections::HashMap<String, String> {
        let Some(Ok(rows)) = self.skills.catalog_rows.as_ref() else {
            return std::collections::HashMap::new();
        };
        rows.iter()
            .filter(|c| !c.tldr.trim().is_empty())
            .map(|c| (c.name.to_ascii_lowercase(), c.tldr.trim().to_string()))
            .collect()
    }

    /// Full-pane Skills workspace, opened from the main sidebar.
    pub(in crate::view) fn render_skills_page(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_catalog_detail = self.skills.modal_catalog.is_some();
        let page: gpui::Div = if let Some(skill) = self.skills.modal_catalog.clone() {
            self.render_catalog_skill_detail_page(skill, t, cx)
        } else {
            self.render_skills_body(t, cx)
        };
        let max_width = if is_catalog_detail {
            780.
        } else {
            crate::view::main_route::WORKSPACE_MAX_WIDTH
        };

        let animated = crate::motion::detail_navigation(
            page,
            ElementId::Name(format!("skills-nav-{}", self.skills.detail_nav_gen).into()),
            self.skills.detail_nav_forward,
            self.skills.detail_nav_at,
            self.reduced(),
        );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(c(t.window))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(zpx(max_width))
                    .flex_1()
                    .min_h_0()
                    .px(crate::view::main_route::workspace_gutter())
                    .pt(crate::view::main_route::workspace_header_top())
                    .pb(zpx(24.))
                    .flex()
                    .flex_col()
                    .child(animated),
            )
            .into_any_element()
    }

    fn render_skills_body(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let missing = self.agent_unavailable();
        let mut body = div().size_full().flex().flex_col().gap(zpx(16.));

        if missing {
            return body.child(
                div()
                    .py(zpx(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .t_body()
                    .text_color(c(t.danger))
                    .child(Icon::Alert.el(zpx(14.)))
                    .child("Keel harness is unavailable"),
            );
        }

        let mode = self.skills.view_mode;
        body = body.child(self.render_skills_top_bar(t, missing, cx));

        let content = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(zpx(12.));
        let tab_content = if mode == SkillsViewMode::Discover {
            self.render_discover_body(content, t, cx)
        } else {
            self.render_installed_body(content, t, cx)
        };

        body.child(crate::motion::tab_transition(
            tab_content,
            ElementId::Name(format!("skills-tab-body-{}", self.skills.tab_nav_gen).into()),
            self.skills.tab_nav_forward,
            self.skills.tab_nav_at,
            self.reduced(),
        ))
    }

    fn render_installed_body(
        &mut self,
        mut body: gpui::Div,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let query = self.skills_filter.read(cx).value().to_string();
        let needle = query.trim().to_lowercase();
        let rows = self.skills.rows.clone();
        let reduced = self.reduced();

        let all_skills =
            match rows {
                None => return body.child(centered_note("Loading skills…", t)),
                Some(Err(err)) => {
                    return body.child(error_block("Couldn't read skills.", err, t).child(
                        button("skills-retry", "Retry", ButtonKind::Secondary, true, t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.load_skills(cx)),
                        ),
                    ));
                }
                Some(Ok(skills)) => skills,
            };

        if let Some(notice) = self.skills.notice.clone() {
            body = body.child(div().t_small().text_color(c(t.danger)).child(notice));
        }
        // The banner rises in, and drops out on Cancel, quicker than it came.
        if let Some(confirm) = self.skills.confirm.clone() {
            let banner = self.render_skill_confirm(&confirm, t, cx);
            body = body.child(crate::motion::appear(
                banner,
                ("skills-confirm-in", self.skills.confirm_gen as usize),
                crate::motion::BASE,
                4.,
                reduced,
            ));
        } else if let Some((n, confirm)) = self.skills.confirm_leaving.clone() {
            let banner = self.render_skill_confirm(&confirm, t, cx);
            body = body.child(crate::motion::dismiss(
                banner,
                ("skills-confirm-out", n as usize),
                reduced,
            ));
        }

        // Creator and usage counts for the Filter menu.
        let mut author_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut usage_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for s in &all_skills {
            *author_counts.entry(installed_creator_label(s)).or_insert(0) += 1;
            *usage_counts
                .entry(infer_skill_usage(s).to_string())
                .or_insert(0) += 1;
        }
        let mut authors: Vec<(String, usize)> = author_counts.into_iter().collect();
        authors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut usages: Vec<(String, usize)> = usage_counts.into_iter().collect();
        usages.sort_by(|a, b| {
            let a_gen = a.0 == "General";
            let b_gen = b.0 == "General";
            a_gen
                .cmp(&b_gen)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.0.cmp(&b.0))
        });

        let search_filter_row = div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(zpx(8.))
            .child(self.render_skills_search(t, cx))
            .child(self.render_creator_menu(&authors, &usages, t, cx));

        let status_filter = self.skills.status_filter;
        let author_filter = self.skills.author_filter.clone();
        let usage_filter = self.skills.installed_usage_filter.clone();

        let matched: Vec<SkillRow> = all_skills
            .into_iter()
            .filter(|row| {
                match status_filter {
                    SkillStatusFilter::All => {}
                    SkillStatusFilter::Enabled => {
                        if !row.enabled {
                            return false;
                        }
                    }
                    SkillStatusFilter::Disabled => {
                        if row.enabled {
                            return false;
                        }
                    }
                }
                if let Some(ref selected_usage) = usage_filter {
                    if infer_skill_usage(row) != selected_usage {
                        return false;
                    }
                }
                if let Some(ref selected_auth) = author_filter {
                    if installed_creator_label(row) != *selected_auth {
                        return false;
                    }
                }
                if !needle.is_empty() {
                    let display_insert = display_command(&row.insert);
                    let builtin_hit = builtin_skill_copy(row)
                        .is_some_and(|(title, _)| title.to_lowercase().contains(&needle));
                    let hit = builtin_hit
                        || row.name.to_lowercase().contains(&needle)
                        || row.description.to_lowercase().contains(&needle)
                        || row.author.to_lowercase().contains(&needle)
                        || row.collection.to_lowercase().contains(&needle)
                        || display_insert.to_lowercase().contains(&needle)
                        || row.insert.to_lowercase().contains(&needle);
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .collect();

        if matched.is_empty() {
            let is_filtering = !needle.is_empty()
                || author_filter.is_some()
                || usage_filter.is_some()
                || status_filter != SkillStatusFilter::All;
            let empty = if is_filtering {
                empty_state(
                    Icon::Search,
                    "No matching skills",
                    Some("Try another search or clear the filters."),
                    Some(
                        button(
                            "skills-reset-filters",
                            "Reset filters",
                            ButtonKind::Secondary,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.skills.author_filter = None;
                            this.skills.installed_usage_filter = None;
                            this.skills.status_filter = SkillStatusFilter::All;
                            this.clear_skills_query(window, cx);
                        }))
                        .into_any_element(),
                    ),
                    t,
                )
            } else {
                empty_state(
                    Icon::Puzzle,
                    "No skills yet",
                    Some("Add a skill folder to teach your agent a workflow."),
                    None,
                    t,
                )
            };
            return body.child(search_filter_row).child(empty);
        }

        let groups = group_installed_skills(matched);
        let ordered_first = groups
            .iter()
            .flat_map(|(_, _, items)| items.iter())
            .next()
            .cloned();
        let selected_skill: Option<SkillRow> = self
            .skills
            .modal_skill
            .as_ref()
            .and_then(|sel| {
                groups
                    .iter()
                    .flat_map(|(_, _, items)| items.iter())
                    .find(|s| s.path == sel.path)
                    .cloned()
            })
            .or(ordered_first);

        if let Some(ref sel) = selected_skill {
            if !self.skills.expanded_content.contains_key(&sel.path) {
                let file = std::path::Path::new(&sel.path).join("SKILL.md");
                let text = std::fs::read_to_string(&file).unwrap_or_default();
                self.skills.expanded_content.insert(sel.path.clone(), text);
            }
        }
        let selected_path = selected_skill.as_ref().map(|s| s.path.as_str());

        const RAIL_HEADER_H: f32 = 20.;
        const RAIL_SUBHEADER_H: f32 = 20.;
        const RAIL_HEADER_GAP: f32 = 6.;
        const RAIL_ROW_H: f32 = 32.;
        const RAIL_ROW_GAP: f32 = 2.;
        const RAIL_SECTION_GAP: f32 = 14.;
        const RAIL_DIVIDER_PT: f32 = 11.;

        let weak = cx.entity().downgrade();
        let row_errors = self.skills.row_errors.clone();
        let avatars = self.skills.catalog_avatars.clone();

        let mut builtin_groups = Vec::new();
        let mut installed_groups = Vec::new();
        for (is_builtin, group_name, items) in groups {
            if is_builtin {
                builtin_groups.push((group_name, items));
            } else {
                installed_groups.push((group_name, items));
            }
        }

        let mut cursor_y: f32 = 0.;
        let mut active_y: Option<f32> = None;

        let render_rail_rows = |items: &[SkillRow],
                                is_builtin: bool,
                                y: &mut f32,
                                active: &mut Option<f32>|
         -> gpui::Div {
            let mut col = div().w_full().flex().flex_col().gap(zpx(RAIL_ROW_GAP));
            for (row_ix, skill) in items.iter().enumerate() {
                if row_ix > 0 {
                    *y += RAIL_ROW_GAP;
                }
                let path = skill.path.clone();
                let is_selected = selected_path == Some(path.as_str());
                if is_selected {
                    *active = Some(*y);
                }
                *y += RAIL_ROW_H;

                let enabled = skill.enabled;
                let has_error = row_errors.contains_key(&path);
                let creator = installed_creator_label(skill);
                let repo = installed_skill_repo(skill).unwrap_or_default();
                let title = builtin_skill_copy(skill)
                    .map(|(t, _)| t.to_string())
                    .unwrap_or_else(|| skill.name.clone());
                let row_id = format!("skill-row-{path}");
                let builtin_icon = builtin_skill_presentation(skill).map(|(_, icon)| icon);
                let avatar = if builtin_icon.is_some() {
                    None
                } else {
                    render_creator_avatar(&creator, &repo, &avatars, 16.0, t)
                };
                let weak_row = weak.clone();
                let skill_for_click = skill.clone();

                let row = div()
                    .id(ElementId::Name(row_id.clone().into()))
                    .hover_probe(row_id.clone())
                    .w_full()
                    .h(zpx(RAIL_ROW_H))
                    .px(zpx(10.))
                    .rounded(r_md())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(9.))
                    .cursor_pointer()
                    .hover_fade_when(!is_selected, c(t.hover), Some(c(t.selected)))
                    .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                    .when(!enabled && !is_selected, |d| d.opacity(0.58))
                    .child(
                        div()
                            .size(zpx(18.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if let Some(icon) = builtin_icon {
                                hover_nav_icon(
                                    ElementId::Name(format!("{row_id}-icon").into()),
                                    row_id.clone(),
                                    icon,
                                    zpx(16.),
                                    c(t.text_faint),
                                    c(t.text),
                                    is_selected,
                                )
                                .into_any_element()
                            } else {
                                avatar.unwrap_or_else(|| {
                                    hover_nav_icon(
                                        ElementId::Name(format!("{row_id}-icon").into()),
                                        row_id.clone(),
                                        Icon::NavSkillsActive,
                                        zpx(15.),
                                        c(t.text_faint),
                                        c(t.text),
                                        is_selected,
                                    )
                                    .into_any_element()
                                })
                            }),
                    )
                    .child(hover_nudge(
                        ElementId::Name(format!("{row_id}-label").into()),
                        row_id,
                        c(t.text_muted),
                        c(t.text),
                        0.,
                        is_selected,
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .t_small()
                            .font_weight(if is_selected {
                                gpui::FontWeight::MEDIUM
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .child(title),
                    ))
                    .when(has_error, |d| {
                        d.child(
                            div()
                                .size(zpx(6.))
                                .flex_none()
                                .rounded_full()
                                .bg(c(t.danger)),
                        )
                    })
                    .when(!has_error && !is_builtin && enabled, |d| {
                        d.child(status_dot(t))
                    })
                    .on_click(move |_, _, cx| {
                        let skill = skill_for_click.clone();
                        let _ = weak_row.update(cx, |this, cx| {
                            this.select_installed_skill(&skill, cx);
                        });
                    });
                col = col.child(row);
            }
            col
        };

        let mut built_sections: Vec<gpui::Div> = Vec::new();
        if !builtin_groups.is_empty() {
            let count: usize = builtin_groups.iter().map(|(_, items)| items.len()).sum();
            cursor_y += RAIL_HEADER_H;
            let mut section = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(zpx(RAIL_HEADER_GAP))
                .child(
                    div()
                        .h(zpx(RAIL_HEADER_H))
                        .px(zpx(10.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .t_caption()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text_faint))
                                .child("Built-in"),
                        )
                        .child(
                            div()
                                .t_caption()
                                .text_color(c(t.text_faint))
                                .child(count.to_string()),
                        ),
                );
            for (_group_name, items) in &builtin_groups {
                cursor_y += RAIL_HEADER_GAP;
                section =
                    section.child(render_rail_rows(items, true, &mut cursor_y, &mut active_y));
            }
            built_sections.push(section);
        }

        {
            let count: usize = installed_groups.iter().map(|(_, items)| items.len()).sum();
            let separated = !builtin_groups.is_empty();
            if separated {
                cursor_y += RAIL_SECTION_GAP + RAIL_DIVIDER_PT;
            }
            cursor_y += RAIL_HEADER_H;
            let weak_add = weak.clone();
            let new_skill_row = div()
                .id("skills-rail-new")
                .w_full()
                .h(zpx(RAIL_ROW_H))
                .px(zpx(10.))
                .rounded(r_md())
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(9.))
                .cursor_pointer()
                .hover_fade(c(t.hover), None)
                .child(
                    div()
                        .size(zpx(18.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::Plus.el(zpx(13.)).text_color(c(t.text_muted))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child("New skill"),
                )
                .on_click(move |_, _, cx| {
                    let _ = weak_add.update(cx, |this, cx| {
                        this.choose_skill_folder(cx);
                    });
                });

            let mut section = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(zpx(RAIL_HEADER_GAP))
                .when(separated, |d| {
                    d.pt(zpx(RAIL_DIVIDER_PT - 1.))
                        .border_t_1()
                        .border_color(c(t.border))
                })
                .child(
                    div()
                        .h(zpx(RAIL_HEADER_H))
                        .px(zpx(10.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .t_caption()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text_faint))
                                .child("Installed"),
                        )
                        .child(
                            div()
                                .t_caption()
                                .text_color(c(t.text_faint))
                                .child(count.to_string()),
                        ),
                )
                .child(new_skill_row);
            cursor_y += RAIL_HEADER_GAP + RAIL_ROW_H;

            let show_subheaders = installed_groups.len() > 1;
            for (group_name, items) in &installed_groups {
                if show_subheaders {
                    cursor_y += RAIL_HEADER_GAP;
                    section = section.child(
                        div()
                            .h(zpx(RAIL_SUBHEADER_H))
                            .px(zpx(10.))
                            .flex()
                            .items_end()
                            .t_caption()
                            .text_color(c(t.text_faint))
                            .child((*group_name).to_string()),
                    );
                    cursor_y += RAIL_SUBHEADER_H;
                }
                cursor_y += RAIL_HEADER_GAP;
                section =
                    section.child(render_rail_rows(items, false, &mut cursor_y, &mut active_y));
            }
            built_sections.push(section);
        }

        let sliding_pill = active_y.map(|y| {
            let base = div()
                .absolute()
                .left_0()
                .right_0()
                .h(zpx(RAIL_ROW_H))
                .rounded(r_md())
                .bg(c(t.selected));
            if reduced {
                base.top(zpx(y)).into_any_element()
            } else {
                base.with_spring(
                    "skills-installed-rail-pill",
                    SpringAnimation::new(crate::motion::PILL_SPRING).to(zpx(y)),
                    |el, y| el.top(y),
                )
                .into_any_element()
            }
        });

        let list_sections = div()
            .relative()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(zpx(RAIL_SECTION_GAP))
            .pb(zpx(20.))
            .children(sliding_pill)
            .children(built_sections);

        let scroll = self.skills.installed_scroll.clone();
        let left_rail = div()
            .w(zpx(276.))
            .flex_none()
            .min_h_0()
            .h_full()
            .pr(zpx(14.))
            .border_r_1()
            .border_color(c(t.border))
            .flex()
            .flex_col()
            .gap(zpx(12.))
            .child(search_filter_row)
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("skills-installed-scroll")
                            .track_scroll(&scroll)
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .pr(zpx(6.))
                            .child(list_sections),
                    )
                    .child(
                        gpui_base::Scrollbar::vertical(&scroll)
                            .id("skills-installed-scrollbar")
                            .mode(gpui_base::ScrollbarMode::Scrolling),
                    ),
            );

        let detail_body = match selected_skill {
            Some(skill) => self.render_installed_skill_pane(skill, false, t, cx),
            None => centered_note("Select a skill to inspect its instructions.", t),
        };
        let right_pane = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .pl(zpx(24.))
            .flex()
            .flex_col()
            .child(detail_body);

        body.child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(left_rail)
                .child(right_pane),
        )
    }

    fn render_skills_top_bar(
        &mut self,
        t: Tokens,
        _missing: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mode = self.skills.view_mode;
        let installed_count = self
            .skills
            .rows
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|rows| rows.len());
        let catalog_count = self
            .skills
            .catalog_rows
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|rows| rows.len());

        let right_action: AnyElement = match mode {
            SkillsViewMode::Installed => div().into_any_element(),
            SkillsViewMode::Discover => {
                let refreshing = self.skills.catalog_refreshing;
                icon_button("skills-catalog-refresh", Icon::Reload, t)
                    .when(refreshing, |d| d.opacity(0.45))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| {
                            crate::view::tooltip::Tip::new(
                                if refreshing {
                                    "Refreshing…"
                                } else {
                                    "Refresh catalog"
                                },
                                t,
                            )
                        })
                        .into()
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if !this.skills.catalog_refreshing {
                            this.load_catalog(true, cx);
                        }
                    }))
                    .into_any_element()
            }
        };

        // Segmented Installed / Discover switch, drawn like Settings' segmented
        // control: an input-fill track with a raised, hairline-bordered pill.
        let make_tab = |id: &'static str,
                        label: &'static str,
                        count: Option<usize>,
                        target: SkillsViewMode| {
            view_tab(id, label, count, mode == target, t).on_click(cx.listener(
                move |this, event: &ClickEvent, _, cx| {
                    if this.skills.view_mode == target {
                        return;
                    }
                    let forward = target == SkillsViewMode::Discover;
                    this.skills.view_mode = target;
                    this.skills.creator_menu_open = false;
                    this.skills.catalog_filter_menu_open = false;
                    this.skills.category_menu_open = false;
                    this.skills.notice = None;
                    this.skills.tab_nav_gen = this.skills.tab_nav_gen.wrapping_add(1);
                    this.skills.tab_nav_forward = forward;
                    this.skills.tab_nav_at = (!event.is_keyboard()).then(std::time::Instant::now);
                    if target == SkillsViewMode::Discover {
                        this.load_catalog(false, cx);
                    } else {
                        this.load_skills(cx);
                    }
                    cx.notify();
                },
            ))
        };

        let active_tab_id = match mode {
            SkillsViewMode::Installed => "skills-tab-installed",
            SkillsViewMode::Discover => "skills-tab-discover",
        };
        let tabs = view_tabs(
            "skills-tab-underline",
            active_tab_id,
            [
                make_tab(
                    "skills-tab-installed",
                    "Installed",
                    installed_count,
                    SkillsViewMode::Installed,
                ),
                make_tab(
                    "skills-tab-discover",
                    "Discover",
                    catalog_count,
                    SkillsViewMode::Discover,
                ),
            ],
            t,
        );

        page_header(
            "Skills",
            "Reusable instructions and workflows your agents can run.",
            tabs,
            right_action,
            t,
        )
    }

    fn render_discover_body(
        &mut self,
        mut body: gpui::Div,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let query = self.skills_filter.read(cx).value().to_string();
        let needle = query.trim().to_lowercase();
        let catalog = self.skills.catalog_rows.clone();

        if let Some(notice) = self.skills.notice.clone() {
            body = body.child(div().t_small().text_color(c(t.danger)).child(notice));
        } else if let Some(warning) = self.skills.catalog_warning.clone() {
            body = body.child(
                div()
                    .t_small()
                    .text_color(c(t.text_muted))
                    .child(format!("Showing cached catalog ({warning})")),
            );
        }

        let all_entries = match catalog {
            None => return body.child(centered_note("Loading catalog…", t)),
            Some(Err(err)) => {
                return body.child(
                    error_block("Couldn't load the skills catalog.", err, t).child(
                        button(
                            "skills-catalog-retry",
                            "Retry",
                            ButtonKind::Secondary,
                            true,
                            t,
                        )
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.load_catalog(true, cx);
                            },
                        )),
                    ),
                );
            }
            Some(Ok(entries)) => entries,
        };

        let mut category_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut author_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut trending_count = 0usize;
        for s in &all_entries {
            *category_counts.entry(catalog_category(s)).or_insert(0) += 1;
            *author_counts.entry(catalog_author(s)).or_insert(0) += 1;
            if s.trending {
                trending_count += 1;
            }
        }
        let mut categories: Vec<(String, usize)> = category_counts.into_iter().collect();
        categories.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut authors: Vec<(String, usize)> = author_counts.into_iter().collect();
        authors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

        let show_menu = categories.len() > 1 || authors.len() > 1 || trending_count > 0;
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .child(self.render_skills_search(t, cx))
                .when(show_menu, |d| {
                    d.child(self.render_discover_creator_menu(
                        &categories,
                        trending_count,
                        &authors,
                        t,
                        cx,
                    ))
                }),
        );

        let category_filter = self.skills.category_filter.clone();
        let catalog_author_filter = self.skills.catalog_author_filter.clone();
        let matched: Vec<CatalogSkillRow> = all_entries
            .into_iter()
            .filter(|row| {
                if let Some(ref selected_auth) = catalog_author_filter {
                    if catalog_author(row) != *selected_auth {
                        return false;
                    }
                }
                if let Some(ref selected) = category_filter {
                    if selected == "__trending__" {
                        if !row.trending {
                            return false;
                        }
                    } else if catalog_category(row) != *selected {
                        return false;
                    }
                }
                if !needle.is_empty() {
                    let hit = row.name.to_lowercase().contains(&needle)
                        || row.description.to_lowercase().contains(&needle)
                        || row.author.to_lowercase().contains(&needle)
                        || row.category.to_lowercase().contains(&needle)
                        || row.repo.to_lowercase().contains(&needle);
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .collect();

        if matched.is_empty() {
            let is_filtering =
                !needle.is_empty() || category_filter.is_some() || catalog_author_filter.is_some();
            let empty = if is_filtering {
                empty_state(
                    Icon::Search,
                    "No matching skills",
                    Some("Try another search or clear the filters."),
                    Some(
                        button(
                            "skills-discover-reset-filters",
                            "Reset filters",
                            ButtonKind::Secondary,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.skills.category_filter = None;
                            this.skills.catalog_author_filter = None;
                            this.clear_skills_query(window, cx);
                        }))
                        .into_any_element(),
                    ),
                    t,
                )
            } else {
                empty_state(Icon::Puzzle, "The catalog is empty", None, None, t)
            };
            return body.child(empty);
        }

        let weak = cx.entity().downgrade();
        let installing = self.skills.installing.clone();
        let install_errors = self.skills.install_errors.clone();
        let avatars = self.skills.catalog_avatars.clone();

        let render_action = |skill: &CatalogSkillRow| -> AnyElement {
            let id = skill.id.clone();
            let weak_install = weak.clone();
            let skill_for_install = skill.clone();
            if installing.contains(&id) {
                button(
                    format!("catalog-installing-{id}"),
                    "Installing…",
                    ButtonKind::Secondary,
                    false,
                    t,
                )
                .into_any_element()
            } else if skill.update_available {
                button(
                    format!("catalog-update-{id}"),
                    "Update",
                    ButtonKind::Primary,
                    true,
                    t,
                )
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let s = skill_for_install.clone();
                    let _ = weak_install.update(cx, |this, cx| {
                        this.install_catalog_skill(s, true, cx);
                    });
                })
                .into_any_element()
            } else if skill.installed {
                installed_badge(t).into_any_element()
            } else {
                button(
                    format!("catalog-install-{id}"),
                    "Install",
                    ButtonKind::Secondary,
                    true,
                    t,
                )
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let s = skill_for_install.clone();
                    let _ = weak_install.update(cx, |this, cx| {
                        this.install_catalog_skill(s, false, cx);
                    });
                })
                .into_any_element()
            }
        };

        let mut sections = div().flex().flex_col().gap(zpx(24.)).pb(zpx(24.));

        // One compact card of the 3-column Discover grid (Cursor / Linear style).
        let discover_card =
            |skill: &CatalogSkillRow, prefix: &'static str| -> gpui::Stateful<gpui::Div> {
                let summary = if !skill.tldr.trim().is_empty() {
                    skill.tldr.trim().to_string()
                } else {
                    clean_skill_summary(&skill.description)
                };
                let failed = install_errors.contains_key(&skill.id);
                let avatar = render_creator_avatar(&skill.author, &skill.repo, &avatars, 18.0, t);
                let weak_row = weak.clone();
                let skill_for_modal = skill.clone();
                let top = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(10.))
                    .child(icon_tile(avatar, 26., t))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .t_body()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .child(skill.name.clone()),
                            )
                            .when(!skill.author.is_empty(), |d| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .t_caption()
                                        .text_color(c(t.text_faint))
                                        .child(skill.author.clone()),
                                )
                            }),
                    );
                let footer = div()
                    .h(zpx(26.))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .child(cmd_badge(format!("/{}", skill.name), t)),
                    )
                    .when(failed, |d| {
                        d.child(div().t_caption().text_color(c(t.danger)).child("Failed"))
                    })
                    .child(div().flex_none().child(render_action(skill)));
                div()
                    .id(ElementId::Name(
                        format!("catalog-{prefix}-{}", skill.id).into(),
                    ))
                    .w_full()
                    .h(zpx(TRENDING_CARD_H))
                    .p(zpx(14.))
                    .flex()
                    .flex_col()
                    .gap(zpx(8.))
                    .rounded(r_lg())
                    .bg(c(t.surface))
                    .border_1()
                    .border_color(c(t.border))
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover_fade(c(t.hover), None)
                    .child(top)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .t_small()
                            .line_clamp(2)
                            .text_color(c(t.text_muted))
                            .child(summary),
                    )
                    .child(footer)
                    .on_click(move |_, _, cx| {
                        let s = skill_for_modal.clone();
                        let _ = weak_row.update(cx, |this, cx| {
                            this.open_catalog_modal(&s, cx);
                        });
                    })
            };

        // Unfiltered: Trending leads as a 3-column strip, and its skills are
        // left out of the categories below so none appears twice.
        let show_trending =
            category_filter.is_none() && catalog_author_filter.is_none() && needle.is_empty();
        if show_trending {
            let cards: Vec<AnyElement> = matched
                .iter()
                .filter(|s| s.trending)
                .map(|s| discover_card(s, "trending").into_any_element())
                .collect();
            if !cards.is_empty() {
                sections = sections.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(section_label("Trending", t))
                        .child(compact_grid_3col(cards)),
                );
            }
        }

        let mut group_map: std::collections::BTreeMap<String, Vec<&CatalogSkillRow>> =
            std::collections::BTreeMap::new();
        for skill in &matched {
            if show_trending && skill.trending {
                continue;
            }
            group_map
                .entry(catalog_category(skill))
                .or_default()
                .push(skill);
        }
        let mut groups: Vec<(String, Vec<&CatalogSkillRow>)> = group_map.into_iter().collect();
        groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
        for (group_name, items) in groups {
            let cards: Vec<AnyElement> = items
                .into_iter()
                .map(|s| discover_card(s, "grid").into_any_element())
                .collect();
            sections = sections.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(section_label(&group_name, t))
                    .child(compact_grid_3col(cards)),
            );
        }

        let filter_epoch = self.skills.filter_epoch as usize;
        let filter_anim = self.recent_skill_filter_nav();
        let filter_sign = if self.skills.filter_forward {
            1.0
        } else {
            -1.0
        };
        let scroll_list = div()
            .id("skills-catalog-scroll")
            .track_scroll(&self.skills.catalog_scroll)
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .with_animation(
                ("skills-catalog-filter-list", filter_epoch),
                gpui::Animation::new(crate::motion::BASE)
                    .with_easing(crate::motion::ease_out_strong),
                move |el, delta| {
                    if filter_anim {
                        el.relative()
                            .left(zpx(filter_sign * 8.0 * (1.0 - delta)))
                            .opacity(delta)
                    } else {
                        el
                    }
                },
            )
            .child(sections);

        body.child(scroll_list)
    }

    /// Pill search shared by both tabs, with a clear button once there is a query.
    fn render_skills_search(&mut self, t: Tokens, cx: &mut Context<Self>) -> gpui::Div {
        let has_query = !self
            .skills_filter
            .read(cx)
            .value()
            .to_string()
            .trim()
            .is_empty();
        let clear = has_query.then(|| {
            search_clear_button("skills-search-clear-btn", t).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    this.clear_skills_query(window, cx);
                },
            ))
        });
        // The pill is flex_none + fixed height; grow it along this row only.
        search_pill(self.skills_filter.clone().into_any_element(), clear, t)
            .flex_1()
            .min_w_0()
    }

    /// Empty the search field and replay the list settle.
    fn clear_skills_query(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.skills_filter
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.skills.filter_epoch = self.skills.filter_epoch.wrapping_add(1);
        self.skills.filter_at = Some(std::time::Instant::now());
        self.skills
            .installed_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        self.skills
            .catalog_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        cx.notify();
    }

    /// Discover's one Filter menu: category (with Trending) and creator.
    fn render_discover_creator_menu(
        &mut self,
        categories: &[(String, usize)],
        trending: usize,
        authors: &[(String, usize)],
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        const MENU_ID: &str = "discover-creator-menu";
        let author_filter = self.skills.catalog_author_filter.clone();
        let category_filter = self.skills.category_filter.clone();
        let open = self.skills.catalog_filter_menu_open;
        let bounds_cell = self.skills.catalog_filter_btn_bounds.clone();
        let category_label = category_filter.as_deref().map(|k| {
            if k == "__trending__" {
                "Trending".to_string()
            } else {
                k.to_string()
            }
        });
        let has_active = category_label.is_some() || author_filter.is_some();
        let label = match (category_label, author_filter.clone()) {
            (None, None) => "Filter".to_string(),
            (Some(cat), None) => cat,
            (None, Some(a)) => a,
            (Some(cat), Some(a)) => format!("{cat} · {a}"),
        };

        let turn = self.skills.catalog_filter_turn.sync(open);
        let phase = self.menu_phase(MENU_ID, open, cx);
        let menu = phase.map(|leaving| {
            let total: usize = authors.iter().map(|(_, n)| n).sum();
            let pick_category = |this: &mut Self, value: Option<String>, cx: &mut Context<Self>| {
                this.skills.category_filter = value;
                this.skills.catalog_filter_menu_open = false;
                this.skills.filter_epoch = this.skills.filter_epoch.wrapping_add(1);
                this.skills.filter_at = Some(std::time::Instant::now());
                this.skills
                    .catalog_scroll
                    .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                cx.notify();
            };
            let pick_author = |this: &mut Self, value: Option<String>, cx: &mut Context<Self>| {
                this.skills.catalog_author_filter = value;
                this.skills.catalog_filter_menu_open = false;
                this.skills.filter_epoch = this.skills.filter_epoch.wrapping_add(1);
                this.skills.filter_at = Some(std::time::Instant::now());
                this.skills
                    .catalog_scroll
                    .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                cx.notify();
            };

            let mut items: Vec<AnyElement> = Vec::new();
            if categories.len() > 1 || trending > 0 {
                items.push(menu_section_label("Category", t));
                items.push(
                    filter_menu_item("discover-cat-all", t, category_filter.is_none())
                        .child(div().flex_1().child("All categories"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            pick_category(this, None, cx)
                        }))
                        .into_any_element(),
                );
                if trending > 0 {
                    items.push(
                        filter_menu_item(
                            "discover-cat-trending",
                            t,
                            category_filter.as_deref() == Some("__trending__"),
                        )
                        .child(div().flex_1().child("Trending"))
                        .child(menu_count(trending, t))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            pick_category(this, Some("__trending__".to_string()), cx)
                        }))
                        .into_any_element(),
                    );
                }
                items.extend(categories.iter().map(|(cat, count)| {
                    let value = cat.clone();
                    filter_menu_item(
                        format!("discover-cat-{cat}"),
                        t,
                        category_filter.as_deref() == Some(cat.as_str()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(cat.clone()))
                    .child(menu_count(*count, t))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pick_category(this, Some(value.clone()), cx)
                    }))
                    .into_any_element()
                }));
            }
            if authors.len() > 1 {
                if !items.is_empty() {
                    items.push(menu_separator(t));
                }
                items.push(menu_section_label("Creator", t));
                items.push(
                    filter_menu_item("discover-creator-all", t, author_filter.is_none())
                        .child(div().flex_1().child("All creators"))
                        .child(menu_count(total, t))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            pick_author(this, None, cx)
                        }))
                        .into_any_element(),
                );
                items.extend(authors.iter().map(|(author, count)| {
                    let value = author.clone();
                    filter_menu_item(
                        format!("discover-creator-{author}"),
                        t,
                        author_filter.as_deref() == Some(author.as_str()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(author.clone()))
                    .child(menu_count(*count, t))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pick_author(this, Some(value.clone()), cx)
                    }))
                    .into_any_element()
                }));
            }

            let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.note_menu_dismissed(MENU_ID);
                this.skills.catalog_filter_menu_open = false;
                cx.notify();
            });
            let at = self
                .skills
                .catalog_filter_btn_bounds
                .get()
                .map(|b| gpui::point(b.right(), b.bottom()));
            super::floating_menu_positioned_with_max_h(
                MENU_ID,
                t,
                FILTER_MENU_W,
                FILTER_MENU_MAX_H,
                gpui::Anchor::TopRight,
                at,
                false,
                leaving,
                self.reduced(),
                dismiss,
                items,
            )
        });

        div()
            .relative()
            .flex_none()
            .child(
                gpui::canvas(
                    move |bounds, _, _| bounds_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(menu)
            .child(filter_trigger(
                "discover-creator-btn",
                label,
                has_active,
                open,
                turn,
                self.reduced(),
                t,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    if this.menu_just_dismissed(MENU_ID) {
                        return;
                    }
                    this.skills.catalog_filter_menu_open = !this.skills.catalog_filter_menu_open;
                    cx.notify();
                }),
            ))
    }

    fn render_catalog_skill_detail_page(
        &mut self,
        skill: CatalogSkillRow,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let id = skill.id.clone();
        let name = skill.name.clone();
        let author = skill.author.clone();
        let category = skill.category.clone();
        let repo = skill.repo.clone();
        let source_url = skill.source_url.clone();
        let tldr = skill.tldr.trim().to_string();
        let when_to_use = skill.when_to_use.clone();
        let has_overview = !tldr.is_empty() || !when_to_use.is_empty();
        let installed = skill.installed;
        let update_available = skill.update_available;
        let is_installing = self.skills.installing.contains(&id);
        let install_error = self.skills.install_errors.get(&id).cloned();
        let avatars = self.skills.catalog_avatars.clone();
        let creator_avatar = render_creator_avatar(&author, &repo, &avatars, 28.0, t);
        let slash_cmd = format!("/{name}");

        let readme_loading = self.skills.catalog_readme_loading.contains(&id);
        let readme_state = self.skills.catalog_readmes.get(&id).cloned();

        let skill_for_install = skill.clone();
        let primary_action: AnyElement = if is_installing {
            button(
                "catalog-detail-installing",
                "Installing…",
                ButtonKind::Primary,
                false,
                t,
            )
            .into_any_element()
        } else if update_available {
            button(
                "catalog-detail-update",
                "Update",
                ButtonKind::Primary,
                true,
                t,
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.install_catalog_skill(skill_for_install.clone(), true, cx);
            }))
            .into_any_element()
        } else if installed {
            installed_badge(t).into_any_element()
        } else {
            button(
                "catalog-detail-install",
                "Install",
                ButtonKind::Primary,
                true,
                t,
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.install_catalog_skill(skill_for_install.clone(), false, cx);
            }))
            .into_any_element()
        };

        let mut actions = div().flex().flex_row().items_center().gap(zpx(8.));
        if !source_url.is_empty() {
            let url = source_url.clone();
            actions = actions.child(
                tip_icon_button("catalog-detail-source", Icon::External, "View source", t)
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, _| {
                        open_browser_url(&url);
                    })),
            );
        }
        actions = actions.child(primary_action);

        let nav_bar = detail_nav_bar(
            back_button("catalog-detail-back", "Discover", t).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.dismiss_catalog_modal(cx);
                },
            )),
            actions,
        );

        let subtitle = if has_overview {
            None
        } else {
            Some(clean_skill_summary(&skill.description)).filter(|s| !s.is_empty())
        };
        let header = render_detail_header(
            &name,
            creator_avatar,
            &author,
            &slash_cmd,
            &[(category, false), (repo, true)],
            Some((
                if installed {
                    "Installed"
                } else {
                    "Not installed"
                },
                installed,
            )),
            subtitle,
            install_error,
            t,
        );

        let instructions_open = self
            .skills
            .detail_instructions_open
            .unwrap_or(!has_overview);
        let instructions_anim = self.recent_skill_instructions_toggle();
        let instructions_gen = self.skills.detail_instructions_gen;
        let reduced = self.reduced();

        let (line_hint, readme_el): (Option<usize>, AnyElement) = match readme_state {
            Some(Ok(text)) => {
                let count = skill_markdown_body(&text).lines().count();
                (
                    (count > 0).then_some(count),
                    render_skill_instructions(&text, t).into_any_element(),
                )
            }
            Some(Err(err)) => {
                let skill_retry = skill.clone();
                let el = div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(zpx(8.))
                    .child(
                        div()
                            .t_small()
                            .text_color(c(t.text_muted))
                            .child(format!("Couldn't load SKILL.md: {err}")),
                    )
                    .child(
                        button(
                            "catalog-readme-retry",
                            "Retry",
                            ButtonKind::Secondary,
                            true,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.skills.catalog_readmes.remove(&skill_retry.id);
                                this.fetch_catalog_readme(&skill_retry, cx);
                            },
                        )),
                    )
                    .into_any_element();
                (None, el)
            }
            None if readme_loading => (
                None,
                div()
                    .t_small()
                    .text_color(c(t.text_faint))
                    .child("Loading SKILL.md…")
                    .into_any_element(),
            ),
            None => (None, div().into_any_element()),
        };

        let doc_card = self.render_detail_doc_card(
            &tldr,
            &when_to_use,
            line_hint,
            instructions_open,
            instructions_anim,
            instructions_gen,
            reduced,
            readme_el,
            t,
            cx,
        );

        let scroll_body = div()
            .id("catalog-detail-scroll")
            .track_scroll(&self.skills.modal_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt(zpx(16.))
            .pb(zpx(24.))
            .pr(zpx(4.))
            .flex()
            .flex_col()
            .gap(zpx(20.))
            .child(header)
            .child(doc_card);

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(zpx(8.))
            .child(nav_bar)
            .child(scroll_body)
    }

    /// Installed's one Filter menu: status, category, and creator.
    fn render_creator_menu(
        &mut self,
        authors: &[(String, usize)],
        usages: &[(String, usize)],
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        const MENU_ID: &str = "skill-creator-menu";
        let author_filter = self.skills.author_filter.clone();
        let usage_filter = self.skills.installed_usage_filter.clone();
        let status_filter = self.skills.status_filter;
        let open = self.skills.creator_menu_open;
        let bounds_cell = self.skills.creator_btn_bounds.clone();

        let status_text = match status_filter {
            SkillStatusFilter::All => None,
            SkillStatusFilter::Enabled => Some("Enabled".to_string()),
            SkillStatusFilter::Disabled => Some("Disabled".to_string()),
        };
        let active_parts: Vec<String> = [status_text, usage_filter.clone(), author_filter.clone()]
            .into_iter()
            .flatten()
            .collect();
        let has_active = !active_parts.is_empty();
        let label = if has_active {
            active_parts.join(" · ")
        } else {
            "Filter".to_string()
        };

        let turn = self.skills.creator_filter_turn.sync(open);
        let phase = self.menu_phase(MENU_ID, open, cx);
        let menu = phase.map(|leaving| {
            let total: usize = authors.iter().map(|(_, n)| n).sum();
            let pick_status =
                |this: &mut Self, value: SkillStatusFilter, cx: &mut Context<Self>| {
                    this.skills.status_filter = value;
                    this.skills.creator_menu_open = false;
                    this.skills.filter_epoch = this.skills.filter_epoch.wrapping_add(1);
                    this.skills.filter_at = Some(std::time::Instant::now());
                    cx.notify();
                };
            let pick_usage = |this: &mut Self, value: Option<String>, cx: &mut Context<Self>| {
                this.skills.installed_usage_filter = value;
                this.skills.creator_menu_open = false;
                this.skills.filter_epoch = this.skills.filter_epoch.wrapping_add(1);
                this.skills.filter_at = Some(std::time::Instant::now());
                this.skills
                    .installed_scroll
                    .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                cx.notify();
            };
            let pick_author = |this: &mut Self, value: Option<String>, cx: &mut Context<Self>| {
                this.skills.author_filter = value;
                this.skills.creator_menu_open = false;
                this.skills.filter_epoch = this.skills.filter_epoch.wrapping_add(1);
                this.skills.filter_at = Some(std::time::Instant::now());
                cx.notify();
            };

            let mut items: Vec<AnyElement> = vec![menu_section_label("Status", t)];
            for (id, text, value) in [
                ("skill-status-all", "All statuses", SkillStatusFilter::All),
                (
                    "skill-status-enabled",
                    "Enabled",
                    SkillStatusFilter::Enabled,
                ),
                (
                    "skill-status-disabled",
                    "Disabled",
                    SkillStatusFilter::Disabled,
                ),
            ] {
                items.push(
                    filter_menu_item(id, t, status_filter == value)
                        .child(div().flex_1().child(text))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            pick_status(this, value, cx)
                        }))
                        .into_any_element(),
                );
            }

            if usages.len() > 1 {
                items.push(menu_separator(t));
                items.push(menu_section_label("Category", t));
                items.push(
                    filter_menu_item("skill-usage-all", t, usage_filter.is_none())
                        .child(div().flex_1().child("All categories"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            pick_usage(this, None, cx)
                        }))
                        .into_any_element(),
                );
                items.extend(usages.iter().map(|(usage, count)| {
                    let value = usage.clone();
                    filter_menu_item(
                        format!("skill-usage-{usage}"),
                        t,
                        usage_filter.as_deref() == Some(usage.as_str()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(usage.clone()))
                    .child(menu_count(*count, t))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pick_usage(this, Some(value.clone()), cx)
                    }))
                    .into_any_element()
                }));
            }

            if authors.len() > 1 {
                items.push(menu_separator(t));
                items.push(menu_section_label("Creator", t));
                items.push(
                    filter_menu_item("skill-creator-all", t, author_filter.is_none())
                        .child(div().flex_1().child("All creators"))
                        .child(menu_count(total, t))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            pick_author(this, None, cx)
                        }))
                        .into_any_element(),
                );
                items.extend(authors.iter().map(|(author, count)| {
                    let value = author.clone();
                    filter_menu_item(
                        format!("skill-creator-{author}"),
                        t,
                        author_filter.as_deref() == Some(author.as_str()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(author.clone()))
                    .child(menu_count(*count, t))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pick_author(this, Some(value.clone()), cx)
                    }))
                    .into_any_element()
                }));
            }

            let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.note_menu_dismissed(MENU_ID);
                this.skills.creator_menu_open = false;
                cx.notify();
            });
            let at = self
                .skills
                .creator_btn_bounds
                .get()
                .map(|b| gpui::point(b.right(), b.bottom()));
            super::floating_menu_positioned_with_max_h(
                MENU_ID,
                t,
                FILTER_MENU_W,
                FILTER_MENU_MAX_H,
                gpui::Anchor::TopRight,
                at,
                false,
                leaving,
                self.reduced(),
                dismiss,
                items,
            )
        });

        div()
            .relative()
            .flex_none()
            .child(
                gpui::canvas(
                    move |bounds, _, _| bounds_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(menu)
            .child(filter_trigger(
                "skill-creator-btn",
                label,
                has_active,
                open,
                turn,
                self.reduced(),
                t,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    if this.menu_just_dismissed(MENU_ID) {
                        return;
                    }
                    this.skills.creator_menu_open = !this.skills.creator_menu_open;
                    cx.notify();
                }),
            ))
    }

    fn render_installed_skill_pane(
        &mut self,
        skill: SkillRow,
        exiting: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let name = skill.name.clone();
        let display_name = builtin_skill_copy(&skill)
            .map(|(title, _)| title.to_string())
            .unwrap_or_else(|| name.clone());
        let path = skill.path.clone();
        let scope = skill.scope.clone();
        let enabled = skill.enabled;
        let author = installed_creator_label(&skill);
        let repo = installed_skill_repo(&skill).unwrap_or_default();
        let usage = infer_skill_usage(&skill);
        let avatars = self.skills.catalog_avatars.clone();
        let skill_icon = installed_skill_icon(&skill, &author, &repo, &avatars, 24.0, t);
        let catalog_summary = self.catalog_summary_for_installed(&skill);
        let source_url = skill.source_url.clone();
        let slash_cmd = display_command(&skill.insert);
        let removable = skill.removable
            && skill.scope != "package"
            && skill.scope != "shared"
            && skill.scope != "builtin";
        let row_error = self.skills.row_errors.get(&path).cloned();
        let reduced = self.reduced();
        let code_view = self.skills.detail_code_view;

        let instructions = self
            .skills
            .expanded_content
            .get(&path)
            .cloned()
            .unwrap_or_else(|| {
                let file = std::path::Path::new(&path).join("SKILL.md");
                std::fs::read_to_string(&file).unwrap_or_default()
            });

        let mut actions = div().flex().flex_row().items_center().gap(zpx(4.));
        if skill.scope != "builtin" {
            let path_finder = path.clone();
            actions = actions.child(
                tip_icon_button("skill-detail-finder", Icon::Folder, "Reveal in Finder", t)
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, _| {
                        reveal_in_finder(&path_finder);
                    })),
            );
        }
        if !source_url.is_empty() {
            let url = source_url.clone();
            actions = actions.child(
                tip_icon_button("skill-detail-source", Icon::External, "View source", t).on_click(
                    cx.listener(move |_, _: &ClickEvent, _, _| {
                        open_browser_url(&url);
                    }),
                ),
            );
        }
        if removable {
            let path_remove = path.clone();
            let name_remove = name.clone();
            actions = actions.child(
                tip_icon_button("skill-detail-remove", Icon::Trash, "Remove…", t).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.skills.confirm_gen += 1;
                        this.skills.confirm_leaving = None;
                        this.skills.confirm = Some(SkillConfirm::Remove {
                            path: path_remove.clone(),
                            name: name_remove.clone(),
                        });
                        cx.notify();
                    }),
                ),
            );
        }
        let control: AnyElement = if let Some(label) = skill_scope_label(&scope) {
            div()
                .px(zpx(8.))
                .py(zpx(3.))
                .rounded(r_md())
                .bg(c(t.surface))
                .border_1()
                .border_color(c(t.border))
                .t_caption()
                .text_color(c(t.text_muted))
                .child(label)
                .into_any_element()
        } else {
            let path_toggle = path.clone();
            let scope_toggle = scope.clone();
            toggle(format!("skill-detail-toggle-{path}"), enabled, t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.toggle_skill(path_toggle.clone(), !enabled, scope_toggle.clone(), cx);
                }))
                .into_any_element()
        };
        actions = actions.child(div().pl(zpx(6.)).child(control));

        // Claude-style top header: title on the left, actions + switch on the right.
        let header_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(zpx(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(12.))
                    .child(icon_tile(skill_icon, 36., t))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .t_title()
                            .text_color(c(t.text))
                            .child(display_name),
                    ),
            )
            .child(actions);

        // Compact metadata strip (Added by / Trigger / Category).
        let meta_cell = |label: &'static str, value: String, mono: bool| {
            div()
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .child(div().t_caption().text_color(c(t.text_faint)).child(label))
                .child(
                    div()
                        .t_small()
                        .when(mono, |d| d.font_family(MONO))
                        .text_color(c(t.text))
                        .child(value),
                )
        };
        let trigger_label = if slash_cmd.is_empty() {
            "Auto".to_string()
        } else {
            format!("{slash_cmd} + auto")
        };
        let meta_strip = div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(zpx(24.))
            .child(meta_cell(
                "Added by",
                if author.is_empty() {
                    "Local".to_string()
                } else {
                    author
                },
                false,
            ))
            .child(meta_cell("Trigger", trigger_label, !slash_cmd.is_empty()))
            .child(meta_cell("Category", usage.to_string(), false));

        let (tldr, when_to_use) = catalog_summary.unwrap_or_default();
        let description_text = if !tldr.is_empty() {
            tldr.clone()
        } else {
            builtin_skill_copy(&skill)
                .map(|(_, summary)| summary.to_string())
                .unwrap_or_else(|| clean_skill_summary(&skill.description))
        };

        // A pending Remove for this skill confirms inline under the header.
        let is_mine =
            |k: &SkillConfirm| matches!(k, SkillConfirm::Remove { path: p, .. } if *p == path);
        let confirm_el: Option<AnyElement> =
            if let Some(conf) = self.skills.confirm.clone().filter(|k| is_mine(k)) {
                let banner = self.render_skill_confirm(&conf, t, cx);
                Some(
                    crate::motion::appear(
                        banner,
                        ("skill-detail-confirm-in", self.skills.confirm_gen as usize),
                        crate::motion::BASE,
                        4.,
                        reduced,
                    )
                    .into_any_element(),
                )
            } else if let Some((n, conf)) = self
                .skills
                .confirm_leaving
                .clone()
                .filter(|(_, k)| is_mine(k))
            {
                let banner = self.render_skill_confirm(&conf, t, cx);
                Some(crate::motion::dismiss(
                    banner,
                    ("skill-detail-confirm-out", n as usize),
                    reduced,
                ))
            } else {
                None
            };

        let line_count = instructions.lines().count();
        let preview_btn = div()
            .id("skill-doc-mode-preview")
            .px(zpx(8.))
            .h(zpx(24.))
            .rounded(r_sm())
            .flex()
            .items_center()
            .gap(zpx(5.))
            .cursor_pointer()
            .when(!code_view, |d| {
                d.bg(c(t.surface))
                    .border_1()
                    .border_color(c(t.border))
                    .text_color(c(t.text))
            })
            .when(code_view, |d| {
                d.text_color(c(t.text_muted))
                    .hover_fade(c(t.hover), Some(c(t.text)))
            })
            .child(Icon::Eye.el(zpx(12.)))
            .child(div().t_caption().child("Preview"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if this.skills.detail_code_view {
                    this.skills.detail_code_view = false;
                    cx.notify();
                }
            }));
        let code_btn = div()
            .id("skill-doc-mode-code")
            .px(zpx(8.))
            .h(zpx(24.))
            .rounded(r_sm())
            .flex()
            .items_center()
            .gap(zpx(5.))
            .cursor_pointer()
            .when(code_view, |d| {
                d.bg(c(t.surface))
                    .border_1()
                    .border_color(c(t.border))
                    .text_color(c(t.text))
            })
            .when(!code_view, |d| {
                d.text_color(c(t.text_muted))
                    .hover_fade(c(t.hover), Some(c(t.text)))
            })
            .child(Icon::Code.el(zpx(12.)))
            .child(div().t_caption().child("Code"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if !this.skills.detail_code_view {
                    this.skills.detail_code_view = true;
                    cx.notify();
                }
            }));
        let mode_switch = div()
            .p(zpx(2.))
            .rounded(r_md())
            .bg(c(t.input))
            .border_1()
            .border_color(c(t.border))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(2.))
            .child(preview_btn)
            .child(code_btn);

        let doc_header = div()
            .w_full()
            .pt(zpx(16.))
            .border_t_1()
            .border_color(c(t.border))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(zpx(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .child(Icon::FileText.el(zpx(12.)).text_color(c(t.text_faint)))
                    .child(
                        div()
                            .t_caption()
                            .font_family(MONO)
                            .text_color(c(t.text_muted))
                            .child(if line_count > 0 {
                                format!("SKILL.md · {line_count} lines")
                            } else {
                                "SKILL.md".to_string()
                            }),
                    ),
            )
            .child(mode_switch);

        let doc_content: AnyElement = if code_view {
            div()
                .w_full()
                .flex_none()
                .rounded(r_lg())
                .border_1()
                .border_color(c(t.border))
                .bg(c(t.surface))
                .px(zpx(16.))
                .py(zpx(14.))
                .child(render_skill_code_view(&instructions, t))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex_none()
                .pt(zpx(4.))
                .child(render_skill_instructions(&instructions, t))
                .into_any_element()
        };

        let doc_section = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(zpx(12.))
            .child(doc_header)
            .child(doc_content);

        let scroll = self.skills.modal_scroll.clone();
        let scroll_id: ElementId = if exiting {
            "skill-detail-scroll-exit".into()
        } else {
            "skill-detail-scroll".into()
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(scroll_id)
                    .when(!exiting, |d| d.track_scroll(&scroll))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(zpx(24.))
                    .pr(zpx(10.))
                    .flex()
                    .flex_col()
                    .gap(zpx(16.))
                    .child(header_row)
                    .child(meta_strip)
                    .when(!description_text.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(zpx(4.))
                                .child(
                                    div()
                                        .t_caption()
                                        .text_color(c(t.text_faint))
                                        .child("Description"),
                                )
                                .child(
                                    div()
                                        .t_small()
                                        .text_color(c(t.text_muted))
                                        .child(description_text),
                                ),
                        )
                    })
                    .when_some(row_error, |d, err| {
                        d.child(div().t_small().text_color(c(t.danger)).child(err))
                    })
                    .children(confirm_el)
                    .when(!when_to_use.is_empty(), |d| {
                        let mut bullets = div().flex().flex_col().gap(zpx(4.));
                        for item in &when_to_use {
                            bullets = bullets.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_start()
                                    .gap(zpx(8.))
                                    .child(
                                        div()
                                            .mt(zpx(6.))
                                            .size(zpx(4.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(c(t.text_faint)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .t_small()
                                            .text_color(c(t.text_muted))
                                            .child(item.clone()),
                                    ),
                            );
                        }
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(zpx(6.))
                                .child(
                                    div()
                                        .t_caption()
                                        .text_color(c(t.text_faint))
                                        .child("When to use"),
                                )
                                .child(bullets),
                        )
                    })
                    .child(doc_section),
            )
            .when(!exiting, |d| {
                d.child(
                    gpui_base::Scrollbar::vertical(&scroll)
                        .id("skill-detail-scrollbar")
                        .mode(gpui_base::ScrollbarMode::Scrolling),
                )
            })
    }

    fn render_skill_confirm(
        &mut self,
        confirm: &SkillConfirm,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (text, action) = match confirm {
            SkillConfirm::Replace { name, .. } => (
                format!("“{name}” is already installed. Replace its folder?"),
                "Replace",
            ),
            SkillConfirm::Remove { name, .. } => (
                format!("Remove “{name}”? This deletes its folder from your skills."),
                "Remove",
            ),
        };
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(zpx(12.))
            .px(zpx(16.))
            .py(zpx(12.))
            .rounded(r_lg())
            .bg(c(t.surface))
            .border_1()
            .border_color(c(t.border))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .t_small()
                    .text_color(c(t.text))
                    .child(text),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .child(
                        button(
                            "skills-confirm-cancel",
                            "Cancel",
                            ButtonKind::Ghost,
                            true,
                            t,
                        )
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.dismiss_skill_confirm(cx)
                            }),
                        ),
                    )
                    .child(
                        button("skills-confirm-go", action, ButtonKind::Danger, true, t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.confirm_skill(cx)),
                        ),
                    ),
            )
    }

    /// Cancel: the banner plays its exit, then goes.
    fn dismiss_skill_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.skills.confirm.take() else {
            return;
        };
        if !self.reduced() {
            self.skills.confirm_gen += 1;
            let n = self.skills.confirm_gen;
            self.skills.confirm_leaving = Some((n, confirm));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::FAST + std::time::Duration::from_millis(20))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this
                        .skills
                        .confirm_leaving
                        .as_ref()
                        .is_some_and(|(m, _)| *m == n)
                    {
                        this.skills.confirm_leaving = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn toggle_skill_expanded(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.skills.modal_skill.as_ref().map(|s| s.path.as_str()) == Some(path) {
            self.dismiss_skill_modal(cx);
        } else if let Some(Ok(rows)) = self.skills.rows.as_ref() {
            if let Some(skill) = rows.iter().find(|r| r.path == path) {
                let skill_clone = skill.clone();
                self.open_skill_modal(&skill_clone, cx);
            }
        }
    }

    /// Debug socket: filter to the pack/author, or expand a skill by name.
    pub(in crate::view) fn dev_toggle_skill_pack(&mut self, label: &str, cx: &mut Context<Self>) {
        // Dev socket `skills memory` / `skills memory:project`: Settings → Memory.
        if let Some(tab) = match label {
            "memory" => Some(MemoryTab::You),
            "memory:project" => Some(MemoryTab::Project),
            _ => None,
        } {
            self.close_pages();
            self.skills.transition = None;
            self.open_memory(cx);
            self.memory.transition = None;
            self.memory.tab = tab;
            cx.notify();
            return;
        }
        if let Some(Ok(rows)) = self.skills.rows.as_ref() {
            if rows.iter().any(|r| {
                r.author.eq_ignore_ascii_case(label) || r.collection.eq_ignore_ascii_case(label)
            }) {
                self.skills.author_filter = if self.skills.author_filter.as_deref() == Some(label) {
                    None
                } else {
                    Some(label.to_string())
                };
                self.skills.filter_epoch = self.skills.filter_epoch.wrapping_add(1);
                cx.notify();
                return;
            }
            if let Some(skill) = rows.iter().find(|r| r.name.eq_ignore_ascii_case(label)) {
                let path = skill.path.clone();
                self.toggle_skill_expanded(&path, cx);
            }
        }
    }

    fn toggle_skill(&mut self, path: String, enabled: bool, scope: String, cx: &mut Context<Self>) {
        if let Some(Ok(rows)) = self.skills.rows.as_mut() {
            if let Some(row) = rows.iter_mut().find(|row| row.path == path) {
                row.enabled = enabled;
            }
        }
        self.skills.row_errors.remove(&path);
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "set_skill_enabled",
                    serde_json::json!({ "path": path, "enabled": enabled, "scope": scope, "cwd": serde_json::Value::Null }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.skills.row_errors.remove(&path);
                        this.commands.clear();
                        this.load_skills(cx);
                    }
                    Err(_) => {
                        if let Some(Ok(rows)) = this.skills.rows.as_mut() {
                            if let Some(row) = rows.iter_mut().find(|row| row.path == path) {
                                row.enabled = !enabled;
                            }
                        }
                        this.skills.row_errors.insert(path, "Couldn't update settings.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_skill_folder(&mut self, cx: &mut Context<Self>) {
        if self.agent_unavailable() {
            return;
        }
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add skill".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.skills.notice = None;
                this.skills.confirm = None;
                let source = path.to_string_lossy().into_owned();
                this.submit_add_skill(source, "user", false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_add_skill(
        &mut self,
        source: String,
        dest: &str,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let dest = dest.to_string();
        let folder = std::path::Path::new(&source)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "add_skill",
                    serde_json::json!({ "source": source, "dest": dest, "cwd": serde_json::Value::Null, "replace": replace }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.skills.confirm = None;
                        this.skills.notice = None;
                        this.skills.added = Some((folder, "user".to_string()));
                        this.commands.clear();
                        this.load_skills(cx);
                        this.load_catalog_cache_only(cx);
                    }
                    Err(err) => {
                        if let Some(name) = err.strip_prefix("exists:").map(str::to_string) {
                            this.skills.confirm_gen += 1;
                            this.skills.confirm_leaving = None;
                            this.skills.confirm = Some(SkillConfirm::Replace { source, dest, name });
                        } else {
                            this.skills.notice = Some(err);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_skill(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.skills.confirm.take() else {
            return;
        };
        match confirm {
            SkillConfirm::Replace { source, dest, .. } => {
                self.submit_add_skill(source, &dest, true, cx)
            }
            SkillConfirm::Remove { path, .. } => self.remove_skill(path, cx),
        }
    }

    fn remove_skill(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "remove_skill",
                    serde_json::json!({ "path": path, "cwd": serde_json::Value::Null }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.skills.notice = None;
                        if this
                            .skills
                            .modal_skill
                            .as_ref()
                            .is_some_and(|s| s.path == path)
                        {
                            this.dismiss_skill_modal(cx);
                        }
                        this.commands.clear();
                        this.load_skills(cx);
                        this.load_catalog_cache_only(cx);
                    }
                    Err(err) => this.skills.notice = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// The slash command as typed in chat (`/skill:x` → `/x`).
fn display_command(insert: &str) -> String {
    insert
        .strip_prefix("/skill:")
        .map(|n| format!("/{n}"))
        .unwrap_or_else(|| insert.to_string())
}

/// Managed scopes show a label instead of an enable toggle: Keel rewrites its
/// built-in skills, and a package owns its own files.
fn skill_scope_label(scope: &str) -> Option<&'static str> {
    match scope {
        "builtin" => Some("Built-in"),
        "package" => Some("Package"),
        _ => None,
    }
}

fn catalog_category(skill: &CatalogSkillRow) -> String {
    if skill.category.is_empty() {
        "Other".to_string()
    } else {
        skill.category.clone()
    }
}

fn catalog_author(skill: &CatalogSkillRow) -> String {
    if skill.author.is_empty() {
        "Other".to_string()
    } else {
        skill.author.clone()
    }
}

/// Two-tier workspace page header: clear H1 title + quiet subtitle on top,
/// full-width hairline underline tab bar beneath.
pub(super) fn page_header(
    title: &'static str,
    subtitle: &'static str,
    tabs: gpui::Div,
    right_action: AnyElement,
    t: Tokens,
) -> gpui::Div {
    div()
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .justify_between()
                .gap(zpx(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(zpx(3.))
                        .child(
                            div()
                                .text_size(zpx(22.))
                                .line_height(zpx(28.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(t.text))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(zpx(13.))
                                .line_height(zpx(18.))
                                .text_color(c(t.text_muted))
                                .child(subtitle),
                        ),
                )
                .child(right_action),
        )
        .child(
            div()
                .w_full()
                .pt(zpx(14.))
                .border_b_1()
                .border_color(c(t.border))
                .child(tabs),
        )
}

/// One tab of a workspace page's underline tab strip (`Installed` / `Discover`).
pub(super) fn view_tab(
    id: &'static str,
    label: &'static str,
    count: Option<usize>,
    active: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .hover_probe(id)
        .relative()
        .pb(zpx(10.))
        .pt(zpx(2.))
        .px(zpx(2.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(7.))
        .cursor_pointer()
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .child(hover_nudge(
            ElementId::Name(format!("{id}-label").into()),
            id,
            c(t.text_muted),
            c(t.text),
            0.,
            active,
            div()
                .text_size(zpx(13.5))
                .line_height(zpx(18.))
                .font_weight(if active {
                    gpui::FontWeight::MEDIUM
                } else {
                    gpui::FontWeight::NORMAL
                })
                .child(label),
        ))
        .when_some(count, |d, n| {
            d.child(hover_nudge(
                ElementId::Name(format!("{id}-count").into()),
                id,
                c(t.text_faint),
                c(t.text),
                0.,
                active,
                div()
                    .px(zpx(6.))
                    .h(zpx(18.))
                    .rounded_full()
                    .bg(c(if active { t.selected } else { t.hover }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(zpx(11.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(n.to_string()),
            ))
        })
}

/// The horizontal container the [`view_tab`] underline tabs sit in, with a
/// critically damped sliding underline bar that tracks the active tab's live width.
pub(super) fn view_tabs(
    underline_id: &'static str,
    active_tab_id: &'static str,
    tabs: impl IntoIterator<Item = gpui::Stateful<gpui::Div>>,
    t: Tokens,
) -> gpui::Div {
    div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(20.))
        .children(tabs)
        .child(tab_underline(underline_id, active_tab_id, c(t.text)))
}

/// Height of the shared search pill. Locked: in a column, `flex_1` grows
/// the pill into a tall capsule (MCP Discover, Dec 2026).
pub(super) const SEARCH_PILL_H: f32 = 32.;

/// The pill search field, with `clear` once there is a query.
///
/// Fixed 32 px tall and `flex_none`, so a column parent cannot stretch it.
/// A caller that shares a row (Skills + its filter) adds `.flex_1().min_w_0()`
/// so the pill still fills the leftover width.
pub(super) fn search_pill(
    input: AnyElement,
    clear: Option<gpui::Stateful<gpui::Div>>,
    t: Tokens,
) -> gpui::Div {
    div()
        .flex_none()
        .min_w_0()
        .h(zpx(SEARCH_PILL_H))
        .px(zpx(12.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(8.))
        .rounded_full()
        .bg(c(t.input))
        .border_1()
        .border_color(c(t.border).opacity(0.55))
        .t_small()
        .text_color(c(t.text_muted))
        .child(Icon::Search.el(zpx(13.)).text_color(c(t.text_faint)))
        .child(div().flex_1().min_w_0().child(input))
        .children(clear)
}

/// The search pill's round clear button.
pub(super) fn search_clear_button(id: &'static str, t: Tokens) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(zpx(20.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(c(t.text_faint))
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), None)
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .child(Icon::Close.sized(crate::icons::IconSize::Xs))
}

/// A muted one-liner centred in the remaining space (loading states).
pub(super) fn centered_note(text: &'static str, t: Tokens) -> gpui::Div {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .t_small()
        .text_color(c(t.text_muted))
        .child(text)
}

pub(super) fn error_block(title: &'static str, err: String, t: Tokens) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(zpx(8.))
        .py(zpx(8.))
        .child(div().t_body().text_color(c(t.text)).child(title))
        .child(div().t_small().text_color(c(t.danger)).child(err))
}

pub(super) fn empty_state(
    icon: Icon,
    title: &'static str,
    hint: Option<&'static str>,
    action: Option<AnyElement>,
    t: Tokens,
) -> gpui::Div {
    crate::view::controls::empty_state(
        icon,
        title,
        hint.map(Into::into),
        action,
        crate::view::controls::EmptyDensity::Page,
        t,
    )
}

#[allow(dead_code)]
fn skill_collection(
    title: &'static str,
    count: usize,
    sections: Vec<gpui::Div>,
    separated: bool,
    t: Tokens,
) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(zpx(10.))
        .when(separated, |d| {
            d.pt(zpx(16.)).border_t_1().border_color(c(t.border))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(zpx(8.))
                .child(
                    div()
                        .t_body()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(c(t.text))
                        .child(title),
                )
                .child(
                    div()
                        .t_caption()
                        .text_color(c(t.text_faint))
                        .child(count.to_string()),
                ),
        )
        .children(sections)
}

/// Quiet group label above a card or strip.
pub(super) use crate::view::controls::section_label;

/// Quiet group label over one hairline card, like Settings' card groups.
#[allow(dead_code)]
pub(super) fn skill_section(
    title: &str,
    rows: Vec<gpui::Stateful<gpui::Div>>,
    t: Tokens,
) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(section_label(title, t))
        .child(skill_list_card(rows, t))
}

/// One surface card with a hairline border; a hairline between rows. The end
/// rows take the card's radius so their hover fill stays inside its corners.
pub(super) fn skill_list_card(rows: Vec<gpui::Stateful<gpui::Div>>, t: Tokens) -> gpui::Div {
    let last = rows.len().saturating_sub(1);
    div()
        .w_full()
        .rounded(r_lg())
        .bg(c(t.surface))
        .border_1()
        .border_color(c(t.border))
        .overflow_hidden()
        .flex()
        .flex_col()
        .children(rows.into_iter().enumerate().map(move |(ix, row)| {
            row.when(ix > 0, |d| d.border_t_1().border_color(c(t.border)))
                .when(ix == 0, |d| d.rounded_t(r_lg()))
                .when(ix == last, |d| d.rounded_b(r_lg()))
        }))
}

/// A rounded-square tile for a skill's avatar. `t.window` sits a step off
/// `t.surface` in both themes (lighter in light, darker in dark).
pub(super) fn icon_tile(avatar: Option<AnyElement>, size: f32, t: Tokens) -> gpui::Div {
    div()
        .size(zpx(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(if size > 32. { r_lg() } else { r_md() })
        .bg(c(t.window))
        .border_1()
        .border_color(c(t.border))
        .child(avatar.unwrap_or_else(|| {
            Icon::Puzzle
                .el(zpx(size * 0.5))
                .text_color(c(t.text_faint))
                .into_any_element()
        }))
}

/// A slash command as a small monospace code badge.
pub(super) fn cmd_badge(cmd: String, t: Tokens) -> gpui::Div {
    div()
        .min_w_0()
        .max_w_full()
        .truncate()
        .px(zpx(5.))
        .py(zpx(1.))
        .rounded(r_sm())
        .bg(c(t.code))
        .border_1()
        .border_color(c(t.border))
        .font_family(MONO)
        .t_caption()
        .text_color(c(t.text_muted))
        .child(cmd)
}

/// A 6 px success dot, shown only for an enabled or installed skill.
pub(super) fn status_dot(t: Tokens) -> gpui::Div {
    div()
        .flex_none()
        .size(zpx(6.))
        .rounded_full()
        .bg(c(t.success))
}

/// The row's trailing chevron. It always holds its 14 px, so the control
/// beside it never moves; only its opacity follows the row's hover.
pub(super) fn row_chevron(key: &str, group: String, t: Tokens) -> AnyElement {
    reveal_on_hover(
        ElementId::Name(format!("{key}-chevron").into()),
        group,
        0.,
        1.,
        div()
            .flex_none()
            .size(zpx(14.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::ChevronDown
                    .el(zpx(12.))
                    .text_color(c(t.text_faint))
                    .with_transformation(gpui::Transformation::rotate(gpui::radians(
                        -std::f32::consts::FRAC_PI_2,
                    ))),
            ),
    )
    .into_any_element()
}

/// Height of one Trending card, so every card in the strip matches.
pub(super) const TRENDING_CARD_H: f32 = 146.;

/// Arranges compact Discover cards into a crisp 3-column grid (Cursor / Linear style),
/// using `flex_basis(0)` on every slot so partial last rows align identically with full rows.
pub(super) fn compact_grid_3col(cards: Vec<AnyElement>) -> gpui::Div {
    let slot =
        |child: Option<AnyElement>| div().flex_1().flex_basis(zpx(0.)).min_w_0().children(child);
    let mut grid = div().w_full().flex().flex_col().gap(zpx(10.));
    let mut it = cards.into_iter();
    while let Some(first) = it.next() {
        let second = it.next();
        let third = it.next();
        grid = grid.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(zpx(10.))
                .child(slot(Some(first)))
                .child(slot(second))
                .child(slot(third)),
        );
    }
    grid
}

/// A list row: avatar tile, semibold name with a status dot, command badge
/// and creator, a two-line summary, a trailing control, and a chevron that
/// appears on hover. Hover changes color and that chevron only.
#[allow(clippy::too_many_arguments)]
pub(super) fn skill_list_row(
    key: String,
    avatar: Option<AnyElement>,
    name: String,
    cmd: String,
    creator: String,
    summary: String,
    dimmed: bool,
    active: bool,
    trailing: AnyElement,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    let group = format!("{key}-hover");
    let title_line = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(6.))
        .min_w_0()
        .child(
            div()
                .min_w_0()
                .truncate()
                .t_body()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(if dimmed { t.text_muted } else { t.text }))
                .child(name),
        )
        .when(active, |d| d.child(status_dot(t)))
        .when(!cmd.is_empty(), |d| d.child(cmd_badge(cmd, t)))
        .when(!creator.is_empty(), |d| {
            d.child(
                div()
                    .flex_none()
                    .t_caption()
                    .text_color(c(t.text_faint))
                    .child("·"),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .t_caption()
                    .text_color(c(t.text_faint))
                    .child(creator),
            )
        });

    div()
        .id(ElementId::Name(key.clone().into()))
        .hover_probe(group.clone())
        .w_full()
        .min_h(zpx(ROW_MIN_H))
        .px(zpx(16.))
        .py(zpx(10.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(12.))
        .cursor_pointer()
        .hover_fade(c(t.hover), None)
        .child(icon_tile(avatar, 28., t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .child(title_line)
                .when(!summary.is_empty(), |d| {
                    d.child(
                        div()
                            .t_small()
                            .line_clamp(2)
                            .text_color(c(if dimmed { t.text_faint } else { t.text_muted }))
                            .child(summary),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .child(trailing)
                .child(row_chevron(&key, group, t)),
        )
}

/// The quiet "Installed" state in place of an Install button.
pub(super) fn installed_badge(t: Tokens) -> gpui::Div {
    div()
        .h(zpx(CONTROL_H))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(4.))
        .t_small()
        .text_color(c(t.text_faint))
        .child(Icon::Check.el(zpx(12.)).text_color(c(t.text_faint)))
        .child("Installed")
}

/// Filter popup geometry: 20% under the shared menu's 360 px cap, with rows,
/// labels and separators tightened by about the same share.
const FILTER_MENU_W: f32 = 220.;
const FILTER_MENU_MAX_H: f32 = 288.;
const FILTER_ROW_H: f32 = 22.;

/// A Filter menu row: the shared menu row at a compact 22 px (was 28).
fn filter_menu_item(
    id: impl Into<gpui::SharedString>,
    t: Tokens,
    checked: bool,
) -> gpui::Stateful<gpui::Div> {
    super::menu_item(id, t, true, checked)
        .min_h(zpx(FILTER_ROW_H))
        .py(zpx(3.))
}

/// Rounded-pill Filter trigger, sized to the search field beside it. Its
/// chevron turns 0 → π as the menu opens (π → 0 closing) and the open-state
/// fill fades in and out, both over BASE on `ease_out_strong`; `turn` is the
/// open/close flip count, so each flip plays once. Still under reduced motion.
#[allow(clippy::too_many_arguments)]
fn filter_trigger(
    id: &'static str,
    label: String,
    active: bool,
    open: bool,
    turn: u64,
    reduced: bool,
    t: Tokens,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    use std::f32::consts::PI;
    let animate = !reduced && turn > 0;
    let chevron = Icon::ChevronDown.el(zpx(12.)).text_color(c(t.text_faint));
    let chevron: AnyElement = if animate {
        chevron
            .with_animation(
                ElementId::Name(format!("{id}-chevron-{turn}").into()),
                gpui::Animation::new(crate::motion::BASE)
                    .with_easing(crate::motion::ease_out_strong),
                move |el, delta| {
                    let turned = if open { delta } else { 1. - delta };
                    el.with_transformation(gpui::Transformation::rotate(gpui::radians(PI * turned)))
                },
            )
            .into_any_element()
    } else {
        let rest = if open { PI } else { 0. };
        chevron
            .with_transformation(gpui::Transformation::rotate(gpui::radians(rest)))
            .into_any_element()
    };
    let trigger = div()
        .id(id)
        .h(zpx(32.))
        .max_w(zpx(240.))
        .pl(zpx(12.))
        .pr(zpx(8.))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(6.))
        .rounded_full()
        .border_1()
        .border_color(c(t.border))
        .t_small()
        .font_weight(if active {
            gpui::FontWeight::MEDIUM
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(c(if active { t.text } else { t.text_muted }))
        .cursor_pointer()
        .hover_fade_when(!open && !active, c(t.hover), None)
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .on_click(on_click)
        .child(div().min_w_0().truncate().child(label))
        .child(chevron);
    if active || !animate {
        return trigger
            .when(active || open, |d| d.bg(c(t.selected)))
            .into_any_element();
    }
    trigger
        .with_animation(
            ElementId::Name(format!("{id}-fill-{turn}").into()),
            gpui::Animation::new(crate::motion::BASE).with_easing(crate::motion::ease_out_strong),
            move |el, delta| {
                let fill = if open { delta } else { 1. - delta };
                el.bg(c(t.selected).opacity(fill))
            },
        )
        .into_any_element()
}

fn menu_section_label(text: &'static str, t: Tokens) -> AnyElement {
    div()
        .px(zpx(8.))
        .pt(zpx(3.))
        .pb(zpx(1.))
        .t_caption()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_faint))
        .child(text)
        .into_any_element()
}

fn menu_separator(t: Tokens) -> AnyElement {
    div()
        .my(zpx(3.))
        .h(zpx(1.))
        .w_full()
        .bg(c(t.border))
        .into_any_element()
}

fn menu_count(n: usize, t: Tokens) -> gpui::Div {
    div()
        .flex_none()
        .text_color(c(t.text_faint))
        .child(n.to_string())
}

pub(super) fn back_button(
    id: &'static str,
    label: &'static str,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(zpx(CONTROL_H))
        .pl(zpx(6.))
        .pr(zpx(8.))
        .rounded(r_md())
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(6.))
        .cursor_pointer()
        .t_small()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(c(t.text_muted))
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), None)
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .child(Icon::Back.el(zpx(13.)))
        .child(label)
}

pub(super) fn tip_icon_button(
    id: &'static str,
    icon: Icon,
    tip: &'static str,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    icon_button(id, icon, t)
        .keel_tooltip(move |_, cx| cx.new(|_| crate::view::tooltip::Tip::new(tip, t)).into())
}

pub(super) fn detail_nav_bar(back: gpui::Stateful<gpui::Div>, actions: gpui::Div) -> gpui::Div {
    div()
        .w_full()
        .h(zpx(32.))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(zpx(12.))
        .child(back)
        .child(actions)
}

/// Detail header: one surface card holding a 40 px avatar tile, the name
/// with its command badge, and a muted metadata line.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_detail_header(
    name: &str,
    avatar: Option<AnyElement>,
    creator: &str,
    slash_cmd: &str,
    details: &[(String, bool)],
    status: Option<(&str, bool)>,
    subtitle: Option<String>,
    error: Option<String>,
    t: Tokens,
) -> gpui::Div {
    let mut parts: Vec<AnyElement> = Vec::new();
    if !creator.is_empty() {
        parts.push(
            div()
                .t_small()
                .text_color(c(t.text_muted))
                .child(creator.to_string())
                .into_any_element(),
        );
    }
    for (text, mono) in details {
        if text.is_empty() {
            continue;
        }
        parts.push(
            div()
                .when(*mono, |d| d.font_family(MONO))
                .t_caption()
                .text_color(c(t.text_faint))
                .child(text.clone())
                .into_any_element(),
        );
    }
    if let Some((label, active)) = status {
        parts.push(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(4.))
                .child(div().size(zpx(6.)).rounded_full().bg(c(if active {
                    t.success
                } else {
                    t.text_faint
                })))
                .child(
                    div()
                        .t_caption()
                        .text_color(c(t.text_muted))
                        .child(label.to_string()),
                )
                .into_any_element(),
        );
    }
    let mut meta = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(zpx(6.));
    for (ix, part) in parts.into_iter().enumerate() {
        if ix > 0 {
            meta = meta.child(div().t_caption().text_color(c(t.text_faint)).child("·"));
        }
        meta = meta.child(part);
    }

    div()
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .gap(zpx(16.))
        .p(zpx(20.))
        .rounded(r_lg())
        .bg(c(t.surface))
        .border_1()
        .border_color(c(t.border))
        .child(icon_tile(avatar, 40., t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(zpx(6.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .t_title()
                                .text_color(c(t.text))
                                .child(name.to_string()),
                        )
                        .when(!slash_cmd.is_empty(), |d| {
                            d.child(cmd_badge(slash_cmd.to_string(), t))
                        }),
                )
                .child(meta)
                .when_some(subtitle, |d, s| {
                    d.child(
                        div()
                            .pt(zpx(2.))
                            .t_body()
                            .text_color(c(t.text_muted))
                            .child(s),
                    )
                })
                .when_some(error, |d, e| {
                    d.child(div().t_small().text_color(c(t.danger)).child(e))
                }),
        )
}

/// The creator's cached GitHub avatar, or a neutral initial.
fn render_creator_avatar(
    author: &str,
    repo: &str,
    avatars: &std::collections::HashMap<String, std::path::PathBuf>,
    size: f32,
    t: Tokens,
) -> Option<AnyElement> {
    if let Some((owner, _)) = repo.split_once('/') {
        let key = owner.to_ascii_lowercase();
        if let Some(path) = avatars.get(&key) {
            if path.is_file() {
                return Some(
                    div()
                        .size(zpx(size))
                        .flex_none()
                        .rounded_full()
                        .overflow_hidden()
                        .child(
                            gpui::img(path.clone())
                                .size(zpx(size))
                                .object_fit(gpui::ObjectFit::Cover),
                        )
                        .into_any_element(),
                );
            }
        }
    }
    let initial = author
        .chars()
        .next()
        .or_else(|| repo.chars().next())
        .map(|ch| ch.to_ascii_uppercase().to_string())?;
    Some(
        div()
            .size(zpx(size))
            .flex_none()
            .rounded_full()
            .bg(c(t.selected))
            .flex()
            .items_center()
            .justify_center()
            .text_size(zpx((size * 0.5).max(9.)))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(c(t.text_muted))
            .child(initial)
            .into_any_element(),
    )
}

impl KeelWindow {
    /// One card for a skill's overview and its collapsible `SKILL.md`.
    #[allow(clippy::too_many_arguments)]
    fn render_detail_doc_card(
        &self,
        tldr: &str,
        when_to_use: &[String],
        line_count: Option<usize>,
        open: bool,
        animating: bool,
        anim_gen: u64,
        reduced: bool,
        body: AnyElement,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let has_overview = !tldr.is_empty() || !when_to_use.is_empty();
        let label = |text: &'static str| {
            div()
                .t_small()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text))
                .child(text)
        };

        let mut card = div()
            .w_full()
            // Keep the full instruction height in the detail viewport's scroll range.
            .flex_none()
            .rounded(r_lg())
            .border_1()
            .border_color(c(t.border))
            .overflow_hidden()
            .flex()
            .flex_col();

        if !tldr.is_empty() {
            card = card.child(
                div()
                    .px(zpx(16.))
                    .py(zpx(12.))
                    .flex()
                    .flex_col()
                    .gap(zpx(4.))
                    .child(label("What it does"))
                    .child(
                        div()
                            .t_body()
                            .text_color(c(t.text_muted))
                            .child(tldr.to_string()),
                    ),
            );
        }
        if !when_to_use.is_empty() {
            let mut bullets = div().flex().flex_col().gap(zpx(4.));
            for item in when_to_use {
                bullets = bullets.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(zpx(8.))
                        .child(
                            div()
                                .mt(zpx(6.))
                                .size(zpx(4.))
                                .flex_none()
                                .rounded_full()
                                .bg(c(t.text_faint)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .t_small()
                                .text_color(c(t.text_muted))
                                .child(item.clone()),
                        ),
                );
            }
            card = card.child(
                div()
                    .px(zpx(16.))
                    .py(zpx(12.))
                    .when(!tldr.is_empty(), |d| {
                        d.border_t_1().border_color(c(t.border))
                    })
                    .flex()
                    .flex_col()
                    .gap(zpx(6.))
                    .child(label("When to use"))
                    .child(bullets),
            );
        }

        let resting_angle = if open {
            0.0
        } else {
            -std::f32::consts::FRAC_PI_2
        };
        let chevron: AnyElement = if reduced || !animating {
            Icon::ChevronDown
                .el(zpx(12.))
                .text_color(c(t.text_faint))
                .with_transformation(gpui::Transformation::rotate(gpui::radians(resting_angle)))
                .into_any_element()
        } else {
            Icon::ChevronDown
                .el(zpx(12.))
                .text_color(c(t.text_faint))
                .with_animation(
                    ElementId::Name(format!("skill-doc-chevron-{anim_gen}").into()),
                    gpui::Animation::new(crate::motion::BASE)
                        .with_easing(crate::motion::ease_out_strong),
                    move |el, delta| {
                        let closed_fraction = if open { 1.0 - delta } else { delta };
                        el.with_transformation(gpui::Transformation::rotate(gpui::radians(
                            -std::f32::consts::FRAC_PI_2 * closed_fraction,
                        )))
                    },
                )
                .into_any_element()
        };

        let meta = match line_count {
            Some(n) => format!("SKILL.md · {n} lines"),
            None => "SKILL.md".to_string(),
        };
        let toggle_row = div()
            .id("skill-detail-instructions-toggle")
            .w_full()
            .min_h(zpx(ROW_MIN_H))
            .px(zpx(16.))
            .when(has_overview, |d| d.border_t_1().border_color(c(t.border)))
            .when(!has_overview, |d| d.rounded_t(r_lg()))
            .when(!open, |d| d.rounded_b(r_lg()))
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(zpx(12.))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.skills.detail_instructions_open = Some(!open);
                this.skills.detail_instructions_gen =
                    this.skills.detail_instructions_gen.wrapping_add(1);
                this.skills.detail_instructions_at = Some(std::time::Instant::now());
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .child(chevron)
                    .child(label("Instructions")),
            )
            .child(
                div()
                    .font_family(MONO)
                    .t_caption()
                    .text_color(c(t.text_faint))
                    .child(meta),
            );
        card = card.child(toggle_row);

        if open {
            let panel = div()
                .w_full()
                .px(zpx(20.))
                .py(zpx(16.))
                .border_t_1()
                .border_color(c(t.border))
                .child(body);
            let panel_el: AnyElement = if animating {
                crate::motion::appear(
                    panel,
                    ("skill-doc-panel", anim_gen as usize),
                    crate::motion::BASE,
                    4.,
                    reduced,
                )
                .into_any_element()
            } else {
                panel.into_any_element()
            };
            card = card.child(panel_el);
        }
        card
    }
}

/// Trim LLM routing keyword tails (`Triggers on — ...`) from raw skill descriptions.
fn clean_skill_summary(raw: &str) -> String {
    let trimmed = raw.trim();
    for marker in ["Triggers on —", "Triggers on -", "Triggers on:"] {
        if let Some(idx) = trimmed.find(marker) {
            let head = trimmed[..idx].trim();
            if !head.is_empty() {
                return head.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// Extract `owner/repo` from an installed skill's `collection` or GitHub `source_url`
/// so we can fetch & display the real GitHub creator logo.
fn installed_skill_repo(skill: &SkillRow) -> Option<String> {
    if let Some((owner, repo)) = skill.collection.split_once('/') {
        if !owner.is_empty() && !repo.is_empty() && !owner.contains(' ') {
            return Some(format!("{owner}/{repo}"));
        }
    }
    if let Some(rest) = skill
        .source_url
        .strip_prefix("https://github.com/")
        .or_else(|| skill.source_url.strip_prefix("http://github.com/"))
    {
        let mut parts = rest.split('/');
        if let (Some(owner), Some(repo)) = (parts.next(), parts.next()) {
            let repo = repo.trim_end_matches(".git");
            if !owner.is_empty() && !repo.is_empty() {
                return Some(format!("{owner}/{repo}"));
            }
        }
    }
    None
}

fn installed_creator_label(skill: &SkillRow) -> String {
    if !skill.author.is_empty() {
        skill.author.clone()
    } else if !skill.collection.is_empty() {
        skill.collection.clone()
    } else {
        "Other".to_string()
    }
}

/// Shipped workflows use product categories and icons, not GitHub avatars or
/// keyword guesses from the instructions. Only engine-marked built-ins qualify.
fn builtin_skill_presentation(skill: &SkillRow) -> Option<(&'static str, Icon)> {
    if skill.scope != "builtin" {
        return None;
    }
    Some(match skill.name.as_str() {
        "keel-docx" => ("Word", Icon::BuiltinWord),
        "keel-pdf-create" => ("PDF", Icon::BuiltinPdfCreate),
        "keel-pdf-edit" => ("PDF", Icon::BuiltinPdfEdit),
        "keel-pdf-extract" => ("PDF", Icon::BuiltinPdfExtract),
        "keel-pptx-create" => ("PowerPoint", Icon::BuiltinSlidesCreate),
        "keel-pptx-edit" => ("PowerPoint", Icon::BuiltinSlidesEdit),
        "keel-pptx-extract" => ("PowerPoint", Icon::BuiltinSlidesExtract),
        "keel-document-design" => ("Document design", Icon::BuiltinDocDesign),
        "keel-design-frames" => ("Design frames", Icon::BuiltinDesignFrames),
        "keel-modeling" => ("3D modeling", Icon::BuiltinModeling),
        _ => ("Other", Icon::LogoKeel),
    })
}

/// Short, human-readable list copy. The detail view keeps the real name and
/// full instructions, and search continues to match the underlying slash command.
fn builtin_skill_copy(skill: &SkillRow) -> Option<(&'static str, &'static str)> {
    if skill.scope != "builtin" {
        return None;
    }
    Some(match skill.name.as_str() {
        "keel-docx" => (
            "Word documents",
            "Create, edit, and convert Word documents and templates.",
        ),
        "keel-pdf-create" => (
            "Create PDFs",
            "Export authored content as a print-ready PDF.",
        ),
        "keel-pdf-edit" => (
            "Edit PDFs",
            "Combine, rearrange, stamp, or fill existing PDFs.",
        ),
        "keel-pdf-extract" => (
            "Extract from PDFs",
            "Pull out text, tables, and fields with page references.",
        ),
        "keel-pptx-create" => (
            "Create presentations",
            "Build editable PowerPoint decks with themes and notes.",
        ),
        "keel-pptx-edit" => (
            "Edit presentations",
            "Update slides, charts, tables, and notes without losing formatting.",
        ),
        "keel-pptx-extract" => (
            "Extract from presentations",
            "Read slide text, tables, charts, and speaker notes.",
        ),
        "keel-document-design" => (
            "Document and deck design",
            "Use layout examples for polished reports, decks, and more.",
        ),
        "keel-design-frames" => (
            "Design frames",
            "Create, edit, and preview native design frames on the board.",
        ),
        "keel-modeling" => (
            "3D modeling",
            "Create, inspect, and export 3D models in the chat’s canvas.",
        ),
        _ => return None,
    })
}

fn installed_skill_icon(
    skill: &SkillRow,
    creator: &str,
    repo: &str,
    avatars: &std::collections::HashMap<String, std::path::PathBuf>,
    size: f32,
    t: Tokens,
) -> Option<AnyElement> {
    if let Some((_, icon)) = builtin_skill_presentation(skill) {
        return Some(
            icon.el(zpx(size.min(24.)))
                .text_color(c(t.accent))
                .into_any_element(),
        );
    }
    render_creator_avatar(creator, repo, avatars, size, t)
}

type InstalledSkillGroup = (bool, &'static str, Vec<SkillRow>);

fn group_installed_skills(skills: Vec<SkillRow>) -> Vec<InstalledSkillGroup> {
    let mut grouped = std::collections::BTreeMap::<_, Vec<_>>::new();
    for skill in skills {
        let is_builtin = skill.scope == "builtin";
        grouped
            .entry((is_builtin, infer_skill_usage(&skill)))
            .or_default()
            .push(skill);
    }
    let mut groups: Vec<_> = grouped
        .into_iter()
        .map(|((is_builtin, category), skills)| (is_builtin, category, skills))
        .collect();
    let builtin_order = [
        "Word",
        "PDF",
        "PowerPoint",
        "Document design",
        "Design frames",
    ];
    groups.sort_by(|a, b| match (a.0, b.0) {
        (true, true) => {
            let rank = |category| builtin_order.iter().position(|&name| name == category);
            rank(a.1)
                .unwrap_or(builtin_order.len())
                .cmp(&rank(b.1).unwrap_or(builtin_order.len()))
                .then_with(|| a.1.cmp(b.1))
        }
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => matches!(a.1, "General" | "Other")
            .cmp(&matches!(b.1, "General" | "Other"))
            .then_with(|| b.2.len().cmp(&a.2.len()))
            .then_with(|| a.1.cmp(b.1)),
    });
    groups
}

/// Infer a clean usage category for locally installed skills that don't carry
/// catalog metadata.
fn infer_skill_usage(skill: &SkillRow) -> &'static str {
    if let Some((category, _)) = builtin_skill_presentation(skill) {
        return category;
    }
    let hay = format!(
        "{} {} {}",
        skill.name.to_lowercase(),
        skill.description.to_lowercase(),
        skill.collection.to_lowercase()
    );
    if hay.contains("animat")
        || hay.contains("motion")
        || hay.contains("design")
        || hay.contains("gesture")
        || hay.contains("css")
        || hay.contains("taste")
        || hay.contains("apple")
        || hay.contains("ui ")
        || hay.contains("sonner")
    {
        "Design & Motion"
    } else if hay.contains("pdf")
        || hay.contains("docx")
        || hay.contains("xlsx")
        || hay.contains("pptx")
        || hay.contains("document")
        || hay.contains("spreadsheet")
    {
        "Documents"
    } else if hay.contains("cloudflare")
        || hay.contains("worker")
        || hay.contains("wrangler")
        || hay.contains("durable")
        || hay.contains("sandbox")
        || hay.contains("deploy")
    {
        "Cloud & Infra"
    } else if hay.contains("react")
        || hay.contains("next")
        || hay.contains("frontend")
        || hay.contains("web-perf")
        || hay.contains("lighthouse")
        || hay.contains("tailwind")
    {
        "Frontend"
    } else if hay.contains("plan")
        || hay.contains("brainstorm")
        || hay.contains("debug")
        || hay.contains("review")
        || hay.contains("workflow")
        || hay.contains("grill")
    {
        "Workflow"
    } else if hay.contains("test")
        || hay.contains("mcp")
        || hay.contains("cli")
        || hay.contains("sdk")
        || hay.contains("code")
    {
        "Engineering"
    } else {
        "General"
    }
}

fn skill_markdown_body(raw: &str) -> String {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if !raw.starts_with("---") {
        return raw.trim().to_string();
    }
    let rest = raw[3..].trim_start_matches(['\r', '\n']);
    if let Some(end) = rest.find("\n---") {
        rest[end + 4..].trim().to_string()
    } else {
        raw.trim().to_string()
    }
}

fn styled_inline(text: &str, spans: &[crate::markdown::InlineSpan], t: Tokens) -> gpui::StyledText {
    let mut highlights: Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> = Vec::new();
    for span in spans {
        if span.range.start >= span.range.end || span.range.end > text.len() {
            continue;
        }
        let mut style = gpui::HighlightStyle::default();
        if span.style.bold {
            style.font_weight = Some(gpui::FontWeight::SEMIBOLD);
            style.color = Some(c(t.text));
        }
        if span.style.italic {
            style.font_style = Some(gpui::FontStyle::Italic);
        }
        if span.style.strike {
            style.strikethrough = Some(gpui::StrikethroughStyle {
                thickness: gpui::px(1.),
                color: Some(c(t.text_faint)),
            });
        }
        if span.style.code {
            style.color = Some(c(t.text));
            style.background_color = Some(c(t.code));
        }
        if span.link.is_some() {
            style.color = Some(c(t.accent));
            style.underline = Some(gpui::UnderlineStyle {
                thickness: gpui::px(1.),
                color: Some(c(t.accent)),
                wavy: false,
            });
        }
        highlights.push((span.range.clone(), style));
    }
    gpui::StyledText::new(text.to_string()).with_highlights(highlights)
}

/// Raw `SKILL.md` source view with monospace line numbers (Claude-style Code tab).
fn render_skill_code_view(text: &str, t: Tokens) -> gpui::Div {
    const MAX_CODE_LINES: usize = 400;
    if text.trim().is_empty() {
        return div()
            .py(zpx(8.))
            .t_small()
            .text_color(c(t.text_faint))
            .child("No instructions found in SKILL.md.");
    }
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let mut out = div().w_full().flex().flex_col().gap(zpx(2.));
    for (idx, line) in lines.iter().take(MAX_CODE_LINES).enumerate() {
        out = out.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(zpx(12.))
                .child(
                    div()
                        .w(zpx(28.))
                        .flex_none()
                        .text_right()
                        .font_family(MONO)
                        .t_caption()
                        .text_color(c(t.text_faint))
                        .child(format!("{}", idx + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(MONO)
                        .t_caption()
                        .text_color(c(t.text_muted))
                        .child(if line.is_empty() {
                            " ".to_string()
                        } else {
                            (*line).to_string()
                        }),
                ),
        );
    }
    if total > MAX_CODE_LINES {
        out = out.child(
            div()
                .pt(zpx(8.))
                .t_caption()
                .text_color(c(t.text_faint))
                .child(format!("Showing first {MAX_CODE_LINES} of {total} lines.")),
        );
    }
    out
}

fn render_skill_instructions(text: &str, t: Tokens) -> gpui::Div {
    let body = skill_markdown_body(text);
    if body.is_empty() {
        return div()
            .py(zpx(8.))
            .t_small()
            .text_color(c(t.text_faint))
            .child("No instructions found in SKILL.md.");
    }

    let blocks = crate::markdown::parse_markdown_blocks("skill-md", &body);
    let mut out = div().flex().flex_col().gap(zpx(10.)).pb(zpx(16.));

    for block in blocks {
        match block {
            crate::markdown::TranscriptBlock::Heading {
                level,
                content,
                spans,
                ..
            } => {
                let styled = styled_inline(&content, &spans, t);
                let heading = match level {
                    1 => div()
                        .pt(zpx(8.))
                        .pb(zpx(4.))
                        .border_b_1()
                        .border_color(c(t.border))
                        .t_title()
                        .text_color(c(t.text))
                        .child(styled),
                    2 => div()
                        .pt(zpx(6.))
                        .pb(zpx(3.))
                        .border_b_1()
                        .border_color(c(t.border))
                        .t_body()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(c(t.text))
                        .child(styled),
                    _ => div()
                        .pt(zpx(4.))
                        .t_small()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(c(t.text))
                        .child(styled),
                };
                out = out.child(heading);
            }
            crate::markdown::TranscriptBlock::Paragraph { content, spans, .. } => {
                out = out.child(
                    div()
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child(styled_inline(&content, &spans, t)),
                );
            }
            crate::markdown::TranscriptBlock::Code {
                language, content, ..
            } => {
                let lang = language.filter(|l| !l.trim().is_empty());
                out = out.child(
                    div()
                        .my(zpx(2.))
                        .rounded(r_md())
                        .bg(c(t.code))
                        .border_1()
                        .border_color(c(t.border))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .when_some(lang, |d, l| {
                            d.child(
                                div()
                                    .px(zpx(10.))
                                    .py(zpx(4.))
                                    .border_b_1()
                                    .border_color(c(t.border))
                                    .t_caption()
                                    .font_family(MONO)
                                    .text_color(c(t.text_faint))
                                    .child(l),
                            )
                        })
                        .child(
                            div()
                                .p(zpx(10.))
                                .t_code()
                                .text_color(c(t.text))
                                .child(content),
                        ),
                );
            }
            crate::markdown::TranscriptBlock::Quote { content, spans, .. } => {
                out = out.child(
                    div()
                        .my(zpx(2.))
                        .pl(zpx(12.))
                        .py(zpx(4.))
                        .border_l_2()
                        .border_color(c(t.accent))
                        .t_small()
                        .text_color(c(t.text_muted))
                        .child(styled_inline(&content, &spans, t)),
                );
            }
            crate::markdown::TranscriptBlock::Rule { .. } => {
                out = out.child(div().my(zpx(4.)).h(zpx(1.)).w_full().bg(c(t.border)));
            }
            crate::markdown::TranscriptBlock::List { items, .. } => {
                let mut list_div = div().flex().flex_col().gap(zpx(5.));
                for item in items {
                    let indent = zpx((item.depth as f32) * 14.0 + 4.0);
                    let task = item.task;
                    let marker = if let Some(checked) = task {
                        div()
                            .size(crate::icons::IconSize::Xs.px())
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(c(t.text_faint))
                            .rounded(zpx(2.))
                            .when(checked, |d| {
                                d.child(Icon::Check.sized(crate::icons::IconSize::Xs))
                            })
                            .into_any_element()
                    } else {
                        div().child(item.marker).into_any_element()
                    };
                    list_div = list_div.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(zpx(8.))
                            .pl(indent)
                            .child(
                                div()
                                    .flex_none()
                                    .t_small()
                                    .text_color(c(t.text_faint))
                                    .child(marker),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .t_small()
                                    .text_color(c(t.text_muted))
                                    .child(styled_inline(&item.text, &item.spans, t)),
                            ),
                    );
                }
                out = out.child(list_div);
            }
            crate::markdown::TranscriptBlock::Table { header, rows, .. } => {
                let has_header = header.iter().any(|c| !c.text.trim().is_empty());
                let mut table = div()
                    .my(zpx(2.))
                    .w_full()
                    .rounded(r_md())
                    .border_1()
                    .border_color(c(t.border))
                    .overflow_hidden()
                    .flex()
                    .flex_col();

                if has_header {
                    let mut hrow = div()
                        .w_full()
                        .bg(c(t.code))
                        .flex()
                        .flex_row()
                        .items_stretch();
                    for (ix, cell) in header.iter().enumerate() {
                        hrow = hrow.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(zpx(10.))
                                .py(zpx(6.))
                                .when(ix > 0, |d| d.border_l_1().border_color(c(t.border)))
                                .t_small()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text))
                                .child(styled_inline(&cell.text, &cell.spans, t)),
                        );
                    }
                    table = table.child(hrow);
                }

                for (rix, row) in rows.iter().enumerate() {
                    let mut rdiv = div()
                        .w_full()
                        .when(has_header || rix > 0, |d| {
                            d.border_t_1().border_color(c(t.border))
                        })
                        .flex()
                        .flex_row()
                        .items_stretch();
                    for (cix, cell) in row.iter().enumerate() {
                        rdiv = rdiv.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(zpx(10.))
                                .py(zpx(6.))
                                .when(cix > 0, |d| d.border_l_1().border_color(c(t.border)))
                                .t_small()
                                .text_color(c(t.text_muted))
                                .child(styled_inline(&cell.text, &cell.spans, t)),
                        );
                    }
                    table = table.child(rdiv);
                }
                out = out.child(table);
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        Icon, SEARCH_PILL_H, SkillRow, builtin_skill_copy, builtin_skill_presentation,
        clean_skill_summary, group_installed_skills, skill_scope_label,
    };

    fn skill(name: &str, scope: &str) -> SkillRow {
        SkillRow::parse(&serde_json::json!({"name": name, "scope": scope, "enabled": true}))
    }

    #[test]
    fn builtin_skills_are_grouped_separately_from_installed_skills() {
        let groups = group_installed_skills(vec![
            skill("local-pdf", "user"),
            skill("keel-pptx-create", "builtin"),
            skill("keel-document-design", "builtin"),
            skill("keel-pdf-edit", "builtin"),
            skill("keel-docx", "builtin"),
            skill("keel-pdf-create", "builtin"),
            skill("keel-pdf-extract", "builtin"),
            skill("keel-pptx-edit", "builtin"),
            skill("keel-pptx-extract", "builtin"),
        ]);
        let counts: Vec<_> = groups
            .iter()
            .map(|(builtin, label, rows)| (*builtin, *label, rows.len()))
            .collect();
        assert_eq!(
            counts,
            [
                (true, "Word", 1),
                (true, "PDF", 3),
                (true, "PowerPoint", 3),
                (true, "Document design", 1),
                (false, "Documents", 1),
            ]
        );
    }

    #[test]
    fn builtin_list_copy_is_scoped_to_shipped_skills() {
        assert_eq!(
            builtin_skill_copy(&skill("keel-pdf-edit", "builtin")).map(|(title, _)| title),
            Some("Edit PDFs")
        );
        assert!(builtin_skill_copy(&skill("keel-pdf-edit", "user")).is_none());
    }

    #[test]
    fn builtin_skill_icons_require_builtin_scope() {
        assert_eq!(
            builtin_skill_presentation(&skill("keel-pdf-edit", "builtin")),
            Some(("PDF", Icon::BuiltinPdfEdit))
        );
        assert_eq!(
            builtin_skill_presentation(&skill("keel-pdf-edit", "user")),
            None
        );
        assert_eq!(
            builtin_skill_presentation(&skill("future-workflow", "builtin")),
            Some(("Other", Icon::LogoKeel))
        );
    }

    #[test]
    fn built_in_and_package_skills_show_a_label_instead_of_a_toggle() {
        assert_eq!(skill_scope_label("builtin"), Some("Built-in"));
        assert_eq!(skill_scope_label("package"), Some("Package"));
        assert_eq!(skill_scope_label("user"), None);
        assert_eq!(skill_scope_label("project"), None);
    }

    #[test]
    fn clean_skill_summary_strips_trigger_keyword_tails() {
        let raw = "Build web animations cleanly. Triggers on — animate, easing, spring, bounce.";
        assert_eq!(clean_skill_summary(raw), "Build web animations cleanly.");
        assert_eq!(
            clean_skill_summary("Plain summary without triggers."),
            "Plain summary without triggers."
        );
    }

    #[test]
    fn search_pill_is_a_fixed_bar_and_does_not_grow_in_a_column() {
        // MCP Discover puts this helper in a flex column above a flex_1 list.
        // flex_1 on the pill itself split that column ~50/50 and rounded_full
        // turned it into a ~260 px capsule. Keep the height locked; callers
        // that share a row (Skills) add flex_1 at the call site.
        assert_eq!(SEARCH_PILL_H, 32.0);
        let src = include_str!("skills.rs");
        let start = src.find("pub(super) fn search_pill(").expect("search_pill");
        let end = src[start..]
            .find(
                "
pub(super) fn search_clear_button",
            )
            .map(|i| start + i)
            .expect("search_clear_button follows search_pill");
        let body = &src[start..end];
        assert!(
            body.contains("flex_none()"),
            "search_pill must be flex_none so a column cannot stretch it"
        );
        let chrome = body
            .split(".child(")
            .next()
            .expect("search_pill has a child");
        assert!(
            !chrome.contains("flex_1()"),
            "the pill's own style must not flex_1; that grows its height in a column"
        );
        assert!(
            body.contains("SEARCH_PILL_H") && body.contains("rounded_full()"),
            "search_pill stays a 32 px rounded pill"
        );
        // Skills still stretches the pill along its search + filter row.
        let skills_call = src
            .split("fn render_skills_search")
            .nth(1)
            .and_then(|rest| rest.split("fn clear_skills_query").next())
            .expect("render_skills_search");
        assert!(
            skills_call.contains(".flex_1()"),
            "Skills must still grow the pill horizontally beside the filter"
        );
    }

    #[test]
    fn skill_row_parses_author_and_source_url() {
        let row = SkillRow::parse(&serde_json::json!({
            "name": "animate",
            "description": "Motion craft",
            "insert": "animate",
            "scope": "user",
            "path": "/Users/test/.agents/skills/animate",
            "enabled": true,
            "manual_only": false,
            "removable": true,
            "collection": "emil",
            "author": "emilkowalski",
            "source_url": "https://github.com/emilkowalski/skills",
        }));
        assert_eq!(row.name, "animate");
        assert_eq!(row.author, "emilkowalski");
        assert_eq!(row.source_url, "https://github.com/emilkowalski/skills");
        assert_eq!(row.collection, "emil");
    }

    #[test]
    fn skill_row_parses_missing_author_gracefully() {
        let row = SkillRow::parse(&serde_json::json!({
            "name": "local-only",
            "description": "Local skill",
            "scope": "user",
            "path": "/tmp/local-only",
            "enabled": false,
        }));
        assert_eq!(row.author, "");
        assert_eq!(row.source_url, "");
        assert_eq!(row.collection, "");
    }
}
