//! A project is a name over an ordered list of folders. The first folder is
//! where new chats start; the others are named roots (`@api/…`). The list
//! lives in `{data_dir}/projects.json`. This view is both designs at once:
//! a Projects section and a create sheet in the folder picker, sidebar rows
//! that unfold, a home page, and a composer scope chip.

use crate::hover_fade::{
    HOVER_IN, HOVER_OUT, HoverFadeExt, reveal_on_hover, reveal_on_hover_curved,
};
use crate::view::tooltip::TooltipExt;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use gpui::{
    AnyElement, ClickEvent, Context, ElementId, Entity, IntoElement, Window, anchored, deferred,
    div, point, prelude::*, px,
};
use gpui_base::input::InputState;
use keel_proto::projects::{self, Project, ProjectFolder};
use keel_theme::Tokens;

use super::composer_view::Picker;
use super::files_panel::fold;
use super::session_summary::{
    SUMMARY_ENTER_MS, SUMMARY_EXIT_MS, SUMMARY_HOVER_DELAY, SUMMARY_WARM_WINDOW,
};
use super::sidebar::{SECTION_HEADER_HEIGHT, filled_button, text_button};
use super::{
    KeelWindow, floating_menu_at, menu_action, menu_item, menu_label, menu_separator, status_dot,
};
use crate::icons::Icon;
use crate::motion::{FoldMotion, ease_out, ease_out_strong};
use crate::state::AppState;
use crate::style::{KeelStyled, c, zpx};

const HOME_ROW_H: f32 = 62.;
/// Chats listed under an unfolded project. The rest stay on the project home.
const SIDE_CHAT_CAP: usize = 3;
const FOLDER_CARD_W: f32 = 300.;
const FOLDER_CARD_LEAVE: Duration = Duration::from_millis(SUMMARY_EXIT_MS as u64);

// Keep the ordinary new-chat destination paired with its draft while the
// project home temporarily uses the same composer and branch picker.
struct PreviousTarget {
    space: Option<String>,
    project: Option<String>,
    branch: Option<String>,
}

#[derive(Clone)]
pub(super) enum ProjectRemoval {
    Projects(Vec<String>),
    Folder {
        id: String,
        name: String,
        folder: ProjectFolder,
        next: Option<String>,
    },
}

pub(super) struct Projects {
    data_dir: std::path::PathBuf,
    pub(super) store: projects::Projects,
    /// Project whose home page is up.
    pub(super) home: Option<String>,
    previous_target: Option<PreviousTarget>,
    /// Sidebar rows currently unfolded.
    pub(super) unfolded: HashSet<String>,
    title_edit: Option<(Entity<InputState>, gpui::Subscription)>,
    home_search: Option<(Entity<InputState>, gpui::Subscription)>,
    home_folded: bool,
    folder_preferences: HashMap<String, bool>,
    home_motion: Option<FoldMotion>,
    folder_menu: Option<String>,
    scope_open: bool,
    pub(super) sheet: Option<Sheet>,
    pub(super) sheet_close_gen: u64,
    pub(super) sheet_error: Option<String>,
    status: HashMap<String, FolderStatus>,
    status_wait: HashSet<String>,
    /// Project chosen from the folder picker, before a chat exists.
    pub(super) picked: Option<String>,
    /// Scope for a project that has no chat yet. Missing means every folder.
    draft_scope: HashMap<String, Vec<String>>,
    /// Dev commands and other keyboard actions skip motion.
    pub(super) instant: bool,
    /// Hover card for a project's folders. `left` starts when the pointer
    /// leaves both the header and the card, so it can cross the gap.
    pub(super) folder_card: Option<FolderCard>,
    folder_card_warm_at: Option<std::time::Instant>,
    /// Suppress hover card after click until pointer leaves.
    pub(super) folder_card_suppressed: Option<String>,
}

pub(super) struct FolderCard {
    id: String,
    y: f32,
    since: std::time::Instant,
    over_header: bool,
    over_card: bool,
    left: Option<std::time::Instant>,
    warm: bool,
}

pub(super) struct Sheet {
    pub(super) name: Entity<InputState>,
    pub(super) rows: Vec<SheetRow>,
    suggestion: String,
    editing: Option<String>,
    generation: u64,
    _subscription: Option<gpui::Subscription>,
}

pub(super) struct SheetRow {
    pub(super) path: String,
    pub(super) alias: Entity<InputState>,
    pub(super) letter: Entity<InputState>,
}

#[derive(Clone, Debug)]
struct FolderStatus {
    branch: String,
    changes: Option<u32>,
    repo: bool,
    exists: bool,
}

impl Projects {
    pub(super) fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(projects::FILE);
        let store = std::fs::read_to_string(&path)
            .map(|text| projects::Projects::parse(&text))
            .unwrap_or_default();
        Self {
            data_dir: data_dir.to_path_buf(),
            store,
            home: None,
            previous_target: None,
            unfolded: HashSet::new(),
            title_edit: None,
            home_search: None,
            home_folded: false,
            folder_preferences: HashMap::new(),
            home_motion: None,
            folder_menu: None,
            scope_open: false,
            sheet: None,
            sheet_close_gen: 0,
            sheet_error: None,
            status: HashMap::new(),
            status_wait: HashSet::new(),
            picked: None,
            draft_scope: HashMap::new(),
            instant: false,
            folder_card: None,
            folder_card_warm_at: None,
            folder_card_suppressed: None,
        }
    }

    pub(super) fn save(&self) {
        let _ = self.write_store(&self.store);
    }

    fn write_store(&self, store: &projects::Projects) -> std::io::Result<()> {
        let path = self.data_dir.join(projects::FILE);
        let tmp = path.with_extension("json.tmp");
        let result =
            std::fs::write(&tmp, store.to_json()).and_then(|()| std::fs::rename(&tmp, &path));
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    pub(super) fn sheet_open(&self) -> bool {
        self.sheet.is_some()
    }

    pub(super) fn close_home(&mut self, state: &mut AppState) {
        if let Some(previous) = self.previous_target.take()
            && self.picked == self.home
        {
            self.picked = previous.project;
            state.new_chat_space = previous.space;
            state.new_chat_no_project = state.new_chat_space.is_none();
            state.reset_branch_for_folder();
            if let Some(branch) = previous.branch {
                state.selected_branch = Some(branch);
                state.branch_manual = true;
            }
        }
        self.folder_menu = None;
        self.title_edit = None;
        self.home = None;
        self.home_search = None;
    }

    /// Dismiss project popovers on Escape, navigation or picker changes.
    pub(super) fn close_scope(&mut self) -> bool {
        let folder = self.folder_menu.take();
        std::mem::take(&mut self.scope_open) || folder.is_some()
    }

    /// True when the create sheet was open.
    pub(super) fn close_sheet(&mut self) -> bool {
        self.sheet_error = None;
        let was_open = self.sheet.take().is_some();
        if was_open {
            self.sheet_close_gen += 1;
        }
        was_open
    }

    fn find(&self, name: &str) -> Option<&Project> {
        self.store.by_name(name)
    }

    /// The project a new chat in `cwd` should join, and the scope to store.
    /// Only joins a project when the project was explicitly picked for new chat
    /// or created from the project's home. A single folder chat session remains
    /// a folder session, even if that folder also belongs to a project.
    pub(super) fn link_plan(&self, cwd: &str) -> Option<(String, Vec<String>)> {
        let active_id = self.picked.as_deref().or(self.home.as_deref())?;
        let project = self.store.project(active_id)?;
        if !project.folders.iter().any(|f| paths_eq(&f.path, cwd)) {
            return None;
        }
        let scope = self.draft_scope.get(active_id).cloned().unwrap_or_default();
        Some((active_id.to_string(), scope))
    }

    pub(super) fn record_chat(&mut self, chat: &str, project: &str, scope: Vec<String>) {
        self.store.chats.insert(
            chat.to_string(),
            projects::ChatScope {
                project: project.to_string(),
                scope,
            },
        );
        self.draft_scope.remove(project);
        self.save();
    }

    /// Folder chip text when `path` is one of a project's folders and a project
    /// is explicitly active (picked or in project home).
    pub(super) fn folder_chip(&self, path: Option<&str>, fallback: String) -> String {
        let Some(path) = path else { return fallback };
        let active_project = self.picked.as_deref().or(self.home.as_deref());
        let Some(id) = active_project else {
            return fallback;
        };
        let Some(project) = self.store.project(id) else {
            return fallback;
        };
        let Some(folder) = project.folders.iter().find(|f| paths_eq(&f.path, path)) else {
            return fallback;
        };
        project_folder_label(project, folder)
    }

    /// Folder chip text for a chat that runs in one of its project's folders:
    /// the project name for the primary folder, `Project · alias` for a
    /// secondary one. `None` for an unlinked chat or a missing project (and
    /// for a cwd that is not one of the project's folders), so the composer
    /// can fall back to the chat's space name.
    pub(super) fn chat_project_label(&self, chat_id: &str, cwd: &str) -> Option<String> {
        let id = self.chat_project_id(chat_id)?;
        let project = self.store.project(&id)?;
        let folder = project.folders.iter().find(|f| paths_eq(&f.path, cwd))?;
        Some(project_folder_label(project, folder))
    }

    /// Alias and the folder's own name, one per folder, for the files tree.
    pub(super) fn file_roots(&self, chat: Option<&str>) -> Vec<(String, String)> {
        let Some(id) = chat
            .and_then(|c| self.store.chats.get(c))
            .map(|l| l.project.clone())
        else {
            return Vec::new();
        };
        let Some(project) = self.store.project(&id) else {
            return Vec::new();
        };
        project
            .folders
            .iter()
            .map(|f| (f.alias.clone(), base_name(&f.path)))
            .collect()
    }

    /// An absolute path inside a project folder, as `@alias/rest`.
    pub(super) fn map_path(&self, chat: Option<&str>, path: &str) -> String {
        if path.is_empty() || path.starts_with('@') {
            return path.to_string();
        }
        let Some(id) = chat
            .and_then(|c| self.store.chats.get(c))
            .map(|l| l.project.clone())
        else {
            return path.to_string();
        };
        map_alias_path(self.store.project(&id), path).unwrap_or_else(|| path.to_string())
    }

    fn scope_project_id(&self, chat: Option<&str>, cwd: Option<&str>) -> Option<String> {
        if let Some(chat) = chat {
            return self
                .store
                .chats
                .get(chat)
                .map(|link| &link.project)
                .filter(|id| self.store.project(id).is_some())
                .cloned();
        }
        if let Some(id) = &self.home
            && self.store.project(id).is_some()
        {
            return Some(id.clone());
        }
        let id = self.picked.as_deref()?;
        let project = self.store.project(id)?;
        if let Some(cwd) = cwd
            && !project.folders.iter().any(|f| paths_eq(&f.path, cwd))
        {
            return None;
        }
        Some(id.to_string())
    }

    /// Absolute folder paths `@` should index, when this chat or the next
    /// folder belongs to a project.
    pub(super) fn mention_dirs(
        &self,
        chat: Option<&str>,
        cwd: Option<&str>,
    ) -> Option<Vec<String>> {
        let id = self.scope_project_id(chat, cwd)?;
        let project = self.store.project(&id)?;
        Some(project.folders.iter().map(|f| norm_path(&f.path)).collect())
    }

    pub(super) fn mention_label(&self, chat: Option<&str>, cwd: Option<&str>) -> Option<String> {
        let id = self.scope_project_id(chat, cwd)?;
        self.store
            .project(&id)
            .map(|p| format!("Files across {}", p.name))
    }

    /// `@` paths across every folder (`api/src/x.ts`), or `None` outside a project.
    pub(super) fn mention_paths(
        &self,
        chat: Option<&str>,
        cwd: Option<&str>,
        cached: &HashMap<String, Vec<String>>,
    ) -> Option<Vec<String>> {
        let id = self.scope_project_id(chat, cwd)?;
        let project = self.store.project(&id)?;
        let mut out = Vec::new();
        for folder in &project.folders {
            let key = norm_path(&folder.path);
            let Some(list) = cached.get(&key).or_else(|| cached.get(&folder.path)) else {
                continue;
            };
            for path in list {
                out.push(format!("{}/{}", folder.alias, path));
            }
        }
        Some(out)
    }

    pub(super) fn mention_loading(
        &self,
        chat: Option<&str>,
        cwd: Option<&str>,
        cached: &HashMap<String, Vec<String>>,
        loading: &HashSet<String>,
    ) -> bool {
        let Some(id) = self.scope_project_id(chat, cwd) else {
            return false;
        };
        let Some(project) = self.store.project(&id) else {
            return false;
        };
        project.folders.iter().any(|f| {
            let key = norm_path(&f.path);
            let ready = cached.contains_key(&key) || cached.contains_key(&f.path);
            !ready || loading.contains(&key) || loading.contains(&f.path)
        })
    }

    fn scope_of(&self, id: &str, chat: Option<&str>) -> Vec<String> {
        if let Some(chat) = chat
            && let Some(link) = self.store.chats.get(chat).filter(|l| l.project == id)
        {
            return link.scope.clone();
        }
        self.draft_scope.get(id).cloned().unwrap_or_default()
    }

    fn scope_aliases(&self, id: &str, chat: Option<&str>) -> Vec<String> {
        let Some(project) = self.store.project(id) else {
            return Vec::new();
        };
        projects::in_scope(project, &self.scope_of(id, chat))
            .into_iter()
            .map(|f| f.alias.clone())
            .collect()
    }

    fn write_scope(&mut self, id: &str, chat: Option<&str>, scope: Vec<String>) {
        if let Some(chat) = chat
            && let Some(link) = self.store.chats.get_mut(chat)
            && link.project == id
        {
            link.scope = scope;
            self.save();
            return;
        }
        self.draft_scope.insert(id.to_string(), scope);
    }

    fn toggle_scope_alias(&mut self, id: &str, chat: Option<&str>, alias: &str) {
        let Some(project) = self.store.project(id).cloned() else {
            return;
        };
        if project.folders.first().is_some_and(|f| f.alias == alias) {
            return;
        }
        let mut scope = self.scope_of(id, chat);
        if scope.is_empty() {
            scope = project
                .folders
                .iter()
                .skip(1)
                .map(|f| f.alias.clone())
                .filter(|a| a != alias)
                .collect();
        } else if let Some(ix) = scope.iter().position(|a| a == alias) {
            scope.remove(ix);
        } else {
            scope.push(alias.to_string());
        }
        let rest: Vec<_> = project
            .folders
            .iter()
            .skip(1)
            .map(|f| f.alias.clone())
            .collect();
        // An empty stored scope means every folder, so primary-only needs
        // an explicit entry even though the primary is always included.
        if scope.is_empty()
            && let Some(primary) = project.primary()
        {
            scope.push(primary.alias.clone());
        }
        if !rest.is_empty() && rest.iter().all(|a| scope.iter().any(|s| s == a)) {
            scope.clear();
        }
        self.write_scope(id, chat, scope);
    }

    fn rename_project(&mut self, id: &str, name: &str) -> std::io::Result<()> {
        let name = name.trim();
        let Some(index) = self.store.projects.iter().position(|p| p.id == id) else {
            return Ok(());
        };
        let project = &mut self.store.projects[index];
        if name.is_empty() || name == project.name {
            return Ok(());
        }
        let previous = std::mem::replace(&mut project.name, name.to_owned());
        if let Err(error) = self.write_store(&self.store) {
            self.store.projects[index].name = previous;
            return Err(error);
        }
        Ok(())
    }

    fn remove_folder(&mut self, id: &str, alias: &str) -> Result<Option<String>, &'static str> {
        let mut updated = self.store.clone();
        let project = updated
            .projects
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("Project unavailable.")?;
        let ix = project
            .folders
            .iter()
            .position(|f| f.alias == alias)
            .ok_or("Folder unavailable.")?;
        if project.folders.len() <= 1 {
            return Err("Keep at least one folder in the project.");
        }
        project.folders.remove(ix);
        let primary = project.folders[0].clone();
        let new_target = (ix == 0).then(|| primary.path.clone());
        // An empty scope means all folders. Removing the last explicit alias
        // must not silently expand access to previously excluded folders.
        let prune = |scope: &mut Vec<String>| {
            if !scope.is_empty() {
                scope.retain(|a| a != alias);
                if scope.is_empty() {
                    scope.push(primary.alias.clone());
                }
            }
        };
        for link in updated.chats.values_mut().filter(|link| link.project == id) {
            prune(&mut link.scope);
        }
        self.write_store(&updated)
            .map_err(|_| "Couldn’t save the project. Try again.")?;
        if let Some(scope) = self.draft_scope.get_mut(id) {
            prune(scope);
        }
        self.store = updated;
        Ok(new_target)
    }

    fn add_folder(&mut self, id: &str, path: String) {
        let path = norm_path(&expand_user_path(&path));
        if !Path::new(&path).is_dir() {
            return;
        }
        let Some(project) = self.store.projects.iter_mut().find(|p| p.id == id) else {
            return;
        };
        if project.folders.iter().any(|f| paths_eq(&f.path, &path)) {
            return;
        }
        let taken: Vec<String> = project.folders.iter().map(|f| f.alias.clone()).collect();
        let alias = projects::default_alias(&path, &taken);
        project.folders.push(ProjectFolder {
            path,
            alias,
            letter: String::new(),
            note: String::new(),
        });
        self.save();
    }

    pub(super) fn state_json(&self) -> serde_json::Value {
        let projects: Vec<_> = self
            .store
            .projects
            .iter()
            .map(|p| {
                serde_json::json!({
                    "id": p.id,
                    "name": p.name,
                    "unfolded": self.unfolded.contains(&p.id),
                    "folders": p.folders.iter().map(|f| serde_json::json!({
                        "alias": f.alias,
                        "path": f.path,
                        "letter": f.letter,
                        "note": f.note,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::json!({
            "count": self.store.projects.len(),
            "chats": self.store.chats.len(),
            "home": self.home.as_ref().and_then(|id| self.store.project(id)).map(|p| p.name.clone()),
            "sheet": self.sheet.is_some(),
            "scope_open": self.scope_open,
            "picked": self.picked.as_ref().and_then(|id| self.store.project(id)).map(|p| p.name.clone()),
            "projects": projects,
        })
    }

    pub(super) fn chat_project_id(&self, chat: &str) -> Option<String> {
        let id = self.store.chats.get(chat)?.project.clone();
        self.store.project(&id).map(|_| id)
    }

    /// Branch label for a folder path, or "…" while its status is still loading.
    pub(super) fn folder_branch_label(&self, path: &str) -> String {
        let key = norm_path(path);
        let Some(status) = self.status.get(&key).or_else(|| self.status.get(path)) else {
            return "…".into();
        };
        if !status.branch.is_empty() {
            status.branch.clone()
        } else if !status.repo {
            "not a repo".into()
        } else {
            "detached".into()
        }
    }

    /// File-change label for one folder. Not a line count, and not a sum.
    pub(super) fn folder_changes_label(&self, path: &str) -> String {
        let key = norm_path(path);
        let Some(status) = self.status.get(&key).or_else(|| self.status.get(path)) else {
            return "…".into();
        };
        folder_changes_text(status.changes, status.repo, status.exists)
    }
}

/// One project folder's chip wording: the project name for the primary
/// folder, `Project · alias` for a secondary one. Shared by the new-chat
/// tab and a chat's read-only tab, so the two cannot drift.
fn project_folder_label(project: &Project, folder: &ProjectFolder) -> String {
    if project
        .folders
        .first()
        .is_some_and(|f| f.alias == folder.alias)
    {
        project.name.clone()
    } else {
        format!("{} · {}", project.name, folder.alias)
    }
}

fn folder_changes_text(changes: Option<u32>, repo: bool, exists: bool) -> String {
    match (changes, repo, exists) {
        (_, _, false) => "missing".into(),
        (_, false, _) => "not a repo".into(),
        (None, true, true) => "unknown".into(),
        (Some(0), true, true) => "clean".into(),
        (Some(n), true, true) => format!("{n} changed"),
    }
}

fn base_name(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .to_string()
}

fn expand_user_path(path: &str) -> String {
    let path = path.trim();
    if path == "~" {
        return std::env::var("HOME").unwrap_or_else(|_| path.to_string());
    }
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return Path::new(&home).join(rest).to_string_lossy().into_owned();
    }
    path.to_string()
}

fn norm_path(path: &str) -> String {
    expand_user_path(path).trim_end_matches('/').to_string()
}

fn paths_eq(a: &str, b: &str) -> bool {
    norm_path(a) == norm_path(b)
}

/// `name alias=path ...`, with the name allowed to contain spaces.
fn parse_spec(arg: &str) -> Result<(String, Vec<(String, String)>), String> {
    let mut name = Vec::new();
    let mut folders = Vec::new();
    for word in arg.split_whitespace() {
        if let Some((alias, path)) = word.split_once('=') {
            if alias.is_empty() || path.is_empty() {
                return Err(format!("bad folder {word}"));
            }
            folders.push((alias.to_string(), expand_user_path(path)));
        } else if folders.is_empty() {
            name.push(word);
        } else {
            return Err(format!("unexpected {word}"));
        }
    }
    let name = name.join(" ");
    if name.is_empty() {
        return Err("need a project name".into());
    }
    Ok((name, folders))
}

fn map_alias_path(project: Option<&Project>, path: &str) -> Option<String> {
    let project = project?;
    let path = norm_path(path);
    let mut best: Option<(usize, String)> = None;
    for folder in &project.folders {
        let root = norm_path(&folder.path);
        if path == root {
            return Some(format!("@{}", folder.alias));
        }
        let prefix = format!("{root}/");
        if path.starts_with(&prefix) && best.as_ref().is_none_or(|(n, _)| root.len() > *n) {
            best = Some((
                root.len(),
                format!("@{}/{}", folder.alias, &path[prefix.len()..]),
            ));
        }
    }
    best.map(|(_, mapped)| mapped)
}

fn hue(ix: usize, t: Tokens) -> u32 {
    match ix % 3 {
        0 => t.accent,
        1 => t.success,
        _ => t.warning,
    }
}

fn mark_letter(folder: &ProjectFolder) -> String {
    folder.mark()
}

pub(super) fn mark(letter: impl Into<gpui::SharedString>, ix: usize, t: Tokens) -> gpui::Div {
    div()
        .w(zpx(14.))
        .flex_none()
        .flex()
        .justify_center()
        .t_caption()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(c(hue(ix, t)))
        .child(letter.into())
}

fn project_action(
    button: gpui::Stateful<gpui::Div>,
    label: impl Into<String>,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    let label: String = label.into();
    button
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.shadow(super::controls::settings_focus_outline(t)))
}

fn project_mark(t: Tokens, size: f32) -> gpui::Div {
    div()
        .size(zpx(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(size * 0.29))
        .border_1()
        .border_color(c(t.info).opacity(0.23))
        .bg(c(t.info).opacity(0.14))
        .text_color(c(t.info).blend(c(t.text).opacity(0.24)))
        .child(Icon::ProjectLayers.el(zpx(size * 0.56)))
}

fn faint(text: impl Into<gpui::SharedString>, t: Tokens) -> gpui::Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .t_small()
        .text_color(c(t.text_faint))
        .child(text.into())
}

fn input_text(input: &Entity<InputState>, cx: &Context<KeelWindow>) -> String {
    input.read(cx).value().trim().to_string()
}

#[allow(dead_code)]
pub(super) fn render_projects_label(t: Tokens) -> gpui::Stateful<gpui::Div> {
    div()
        .id("projects-group-label")
        .h(zpx(SECTION_HEADER_HEIGHT))
        .flex_none()
        .pl_1()
        .pr_1()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .t_caption()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(c(t.text_faint))
        .child(
            div()
                .size(zpx(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::FolderTree.el(zpx(12.))),
        )
        .child("Projects")
}

/// A project collapsible chevron's turn: pointing down (0 rad) when open,
/// right (-π/2 rad) when folded.
#[cfg(test)]
pub(super) fn chevron_turn_radians(folded: bool) -> f32 {
    crate::motion::chevron_radians(if folded { 0. } else { 1. })
}

impl KeelWindow {
    fn sheet_row(
        &self,
        path: String,
        alias: String,
        letter: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SheetRow {
        let alias_in = cx.new(|cx| InputState::new(window, cx).placeholder("alias"));
        alias_in.update(cx, |s, cx| s.set_value(alias, window, cx));
        let letter_in = cx.new(|cx| InputState::new(window, cx).placeholder(""));
        if !letter.is_empty() {
            letter_in.update(cx, |s, cx| s.set_value(letter, window, cx));
        }
        SheetRow {
            path,
            alias: alias_in,
            letter: letter_in,
        }
    }

    fn begin_sheet(
        &mut self,
        name: &str,
        folders: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_in = cx.new(|cx| InputState::new(window, cx).placeholder("Name your project"));
        if !name.is_empty() {
            name_in.update(cx, |s, cx| s.set_value(name.to_string(), window, cx));
        }
        name_in.update(cx, |s, cx| s.focus(window, cx));
        let sub = cx.subscribe_in(
            &name_in,
            window,
            |this, _, event: &gpui_base::input::InputEvent, window, cx| {
                if let gpui_base::input::InputEvent::Change = event {
                    this.projects.sheet_error = None;
                    cx.notify();
                }
                if let gpui_base::input::InputEvent::PressEnter { .. } = event {
                    let has_name = this
                        .projects
                        .sheet
                        .as_ref()
                        .map_or(false, |s| !input_text(&s.name, cx).trim().is_empty());
                    let has_folders = this
                        .projects
                        .sheet
                        .as_ref()
                        .map_or(false, |s| !s.rows.is_empty());
                    if has_name && has_folders {
                        this.commit_sheet(cx);
                    } else if !has_folders {
                        this.pick_sheet_folder(window, cx);
                    }
                    cx.notify();
                }
            },
        );
        let mut rows = Vec::new();
        for (alias, path) in folders {
            rows.push(self.sheet_row(path, alias, String::new(), window, cx));
        }
        let generation = self.projects.sheet.as_ref().map_or(0, |s| s.generation) + 1;
        self.projects.sheet = Some(Sheet {
            name: name_in,
            suggestion: String::new(),
            editing: None,
            rows,
            generation,
            _subscription: Some(sub),
        });
        self.projects.sheet_error = None;
    }

    fn suggest_project_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.projects.sheet else {
            return;
        };
        let value = input_text(&sheet.name, cx);
        if !value.is_empty() && value != sheet.suggestion {
            return;
        }
        sheet.suggestion = sheet
            .rows
            .first()
            .map(|row| {
                let name = base_name(&row.path).replace(['-', '_'], " ");
                let mut chars = name.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .unwrap_or_default();
        sheet.name.update(cx, |s, cx| {
            s.set_value(sheet.suggestion.clone(), window, cx)
        });
    }

    fn remove_sheet_folder(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sheet) = &mut self.projects.sheet {
            if ix < sheet.rows.len() {
                sheet.rows.remove(ix);
                self.suggest_project_name(window, cx);
                self.projects.sheet_error = None;
                cx.notify();
            }
        }
    }

    fn make_sheet_folder_primary(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(sheet) = &mut self.projects.sheet {
            if ix > 0 && ix < sheet.rows.len() {
                let row = sheet.rows.remove(ix);
                sheet.rows.insert(0, row);
                self.suggest_project_name(window, cx);
                cx.notify();
            }
        }
    }

    fn push_sheet_folder(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let path = norm_path(&path);
        if !Path::new(&path).is_dir() {
            self.projects.sheet_error = Some("That isn't a folder.".into());
            return;
        }
        let taken = {
            let Some(sheet) = &self.projects.sheet else {
                return;
            };
            if sheet.rows.iter().any(|r| paths_eq(&r.path, &path)) {
                return;
            }
            sheet
                .rows
                .iter()
                .map(|r| input_text(&r.alias, cx))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        };
        let alias = projects::default_alias(&path, &taken);
        let row = self.sheet_row(path, alias, String::new(), window, cx);
        self.projects.sheet_error = None;
        if let Some(sheet) = &mut self.projects.sheet {
            sheet.rows.push(row);
            self.suggest_project_name(window, cx);
        }
    }

    fn commit_sheet(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let draft = {
            let Some(sheet) = &self.projects.sheet else {
                return None;
            };
            let name = input_text(&sheet.name, cx);
            let rows: Vec<(String, String, String)> = sheet
                .rows
                .iter()
                .map(|row| {
                    (
                        norm_path(&row.path),
                        input_text(&row.alias, cx),
                        input_text(&row.letter, cx),
                    )
                })
                .collect();
            (name, rows)
        };
        let (name, rows) = draft;
        if name.trim().is_empty() {
            self.projects.sheet_error = Some("Name the project.".into());
            return None;
        }
        let mut folders = Vec::new();
        let mut taken = Vec::new();
        for (path, alias, letter) in rows {
            let letter = letter
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_default();
            let error = if alias.len() > 24 {
                Some("Shorten this alias to 24 bytes or less.".to_string())
            } else if !projects::valid_alias(&alias) {
                Some("Use letters, digits, hyphens or underscores for the alias.".to_string())
            } else if taken.contains(&alias) {
                Some(format!(
                    "@{alias} is already in use. Choose a different alias."
                ))
            } else {
                None
            };
            if let Some(error) = error {
                if let Some(sheet) = &mut self.projects.sheet {
                    sheet.editing = Some(path);
                }
                self.projects.sheet_error = Some(error);
                return None;
            }
            taken.push(alias.clone());
            folders.push(ProjectFolder {
                path,
                alias,
                letter,
                note: String::new(),
            });
        }
        if folders.is_empty() {
            self.projects.sheet_error = Some("Add a folder.".into());
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.projects.store.projects.push(Project {
            id: id.clone(),
            name,
            folders,
            created_at: AppState::now_ms().max(0) as u64,
        });
        if self.state.is_section_collapsed("projects") {
            self.state.toggle_section_collapsed("projects");
        }
        self.dismiss_project_modal(cx);
        self.open_project_home(&id, cx);
        self.projects.save();
        self.projects.sheet = None;
        self.projects.sheet_error = None;
        Some(id)
    }

    pub(super) fn project_chats(&self, id: &str) -> Vec<(String, String, i64)> {
        let mut rows: Vec<_> = self
            .projects
            .store
            .chats_of(id)
            .into_iter()
            .filter_map(|chat| {
                let item = self.state.chats.get(chat)?;
                if item.archived || item.tombstoned {
                    return None;
                }
                Some((item.id.clone(), item.title.clone(), item.last_message_at))
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.2));
        rows
    }

    /// `ui-dev.sock` commands that drive the real project list.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    pub(super) fn project_dev(
        &mut self,
        cmd: &str,
        arg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        self.projects.instant = true;
        let result = match cmd {
            "project_create" => self.dev_project_create(arg),
            "project_note" => self.dev_project_note(arg),
            "project_open" => self.dev_project_open(arg, cx),
            "project_home" => self.dev_project_home(arg, cx),
            "project_add_folder" => {
                let Some(id) = self.projects.home.clone() else {
                    return "error: no project open".into();
                };
                self.projects.add_folder(&id, arg.to_owned());
                self.refresh_folder_status(cx);
                "ok".into()
            }
            "project_main" => match self.make_home_folder_primary(arg, cx) {
                Ok(()) => "ok".into(),
                Err(message) => format!("error: {message}"),
            },
            "project_new" => {
                self.open_project_modal(window, cx);
                "ok".into()
            }
            "project_modal_off" => {
                self.dismiss_project_modal(cx);
                "ok".into()
            }
            "project_select" => {
                if arg == "off" {
                    self.exit_project_select_mode(cx);
                } else {
                    self.enter_project_select_mode(cx);
                }
                "ok".into()
            }
            "project_toggle" => {
                self.toggle_project_selection(arg, cx);
                "ok".into()
            }
            "project_ask_delete" => {
                self.ask_delete_projects(self.selected_projects.clone(), cx);
                "ok".into()
            }
            "project_menu" => {
                if arg == "off" {
                    self.show_projects_menu = false;
                } else {
                    self.show_projects_menu = true;
                }
                cx.notify();
                "ok".into()
            }
            "project_back" => {
                self.projects.close_sheet();
                self.dismiss_project_modal(cx);
                cx.notify();
                "ok".into()
            }
            "project_commit" => match self.commit_sheet(cx) {
                Some(_) => {
                    self.set_picker(None, cx);
                    "ok".into()
                }
                None => self
                    .projects
                    .sheet_error
                    .clone()
                    .unwrap_or_else(|| "error: could not create".into()),
            },
            "project_sheet" => {
                if arg.is_empty() || arg == "off" {
                    self.projects.close_sheet();
                    if self.open_picker() == Some(Picker::Folder) {
                        self.set_picker(None, cx);
                    }
                    "ok".into()
                } else {
                    match parse_spec(arg) {
                        Ok((name, folders)) => {
                            self.set_picker(None, cx);
                            self.begin_sheet(&name, folders, window, cx);
                            self.project_modal_gen = self.project_modal_gen.wrapping_add(1);
                            self.project_modal_open = true;
                            self.project_modal_leaving = None;
                            cx.notify();
                            "ok".into()
                        }
                        Err(err) => format!("error: {err}"),
                    }
                }
            }
            "project_unfold" => {
                self.projects.instant = false;
                self.dev_project_unfold(arg, true)
            }
            "project_fold" => {
                self.projects.instant = false;
                if arg == "home" {
                    self.toggle_project_details(true);
                    "ok".into()
                } else {
                    self.dev_project_unfold(arg, false)
                }
            }
            "project_scope" => {
                if arg == "off" {
                    self.projects.close_scope();
                    "ok".into()
                } else {
                    self.dev_project_scope(cx)
                }
            }
            "project_files" => {
                self.projects.close_scope();
                self.leave_project_home();
                self.set_picker(None, cx);
                // An empty chat sits on the hero, which hides the files
                // panel. Nudge the local row so the tree can be shown.
                if let Some(id) = self.current_chat.clone()
                    && let Some(chat) = self.state.chats.get_mut(&id)
                    && chat.last_message_at == 0
                {
                    chat.last_message_at = 1;
                }
                self.files.tab = super::files_panel::FilesTab::Files;
                self.open_right_tab(super::right_panel::RightTabKind::File, window, cx);
                "ok".into()
            }
            _ => format!("error: unknown project command {cmd}"),
        };
        result
    }

    fn dev_project_create(&mut self, arg: &str) -> String {
        let (name, folders) = match parse_spec(arg) {
            Ok(v) => v,
            Err(err) => return format!("error: {err}"),
        };
        if folders.is_empty() {
            return "error: need alias=path".into();
        }
        let mut taken = Vec::new();
        let mut rows = Vec::new();
        for (alias, path) in folders {
            if !projects::valid_alias(&alias) {
                return format!("error: bad alias {alias}");
            }
            if taken.iter().any(|t| t == &alias) {
                return format!("error: {alias} is used twice");
            }
            taken.push(alias.clone());
            rows.push(ProjectFolder {
                path: norm_path(&path),
                alias,
                letter: String::new(),
                note: String::new(),
            });
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.projects.store.projects.push(Project {
            id: id.clone(),
            name,
            folders: rows,
            created_at: AppState::now_ms().max(0) as u64,
        });
        self.projects.picked = Some(id);
        self.projects.save();
        "ok".into()
    }

    fn dev_project_note(&mut self, arg: &str) -> String {
        let Some((id, rest)) = match_named(&self.projects.store, arg)
            .map(|(project, rest)| (project.id.clone(), rest.to_string()))
        else {
            return "error: no such project".into();
        };
        let mut words = rest.splitn(2, char::is_whitespace);
        let Some(alias) = words.next().filter(|s| !s.is_empty()) else {
            return "error: project_note <project> <alias> <note>".into();
        };
        let alias = alias.to_string();
        let note = words.next().unwrap_or("").trim().to_string();
        let Some(project) = self.projects.store.projects.iter_mut().find(|p| p.id == id) else {
            return "error: no such project".into();
        };
        let Some(folder) = project.folders.iter_mut().find(|f| f.alias == alias) else {
            return format!("error: no folder {alias}");
        };
        folder.note = note;
        self.projects.save();
        "ok".into()
    }

    fn dev_project_open(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        let Some(project) = match_named(&self.projects.store, arg).map(|(p, _)| p.clone()) else {
            return "error: no such project".into();
        };
        let id = project.id.clone();
        self.projects.picked = Some(id.clone());
        self.projects.unfolded.insert(id.clone());
        if let Some(chat) = self.project_chats(&id).into_iter().next() {
            self.leave_project_home();
            self.close_pages();
            self.state.open_or_focus_tab(&chat.0);
            return "ok".into();
        }
        let Some(path) = project.primary().map(|f| f.path.clone()) else {
            return "error: project has no folder".into();
        };
        let Some(client) = self.client.clone() else {
            return "error: no engine".into();
        };
        let harness = self.selected_harness.clone();
        let model = self.selected_model.clone();
        let effort = self.selected_effort.clone();
        let permission = self.effective_permission().as_str().to_string();
        let plan_mode = self.plan_on_value();
        let title = project.name.clone();
        cx.spawn(async move |this, cx| {
            let space = client
                .call("create_space", serde_json::json!({ "path": path }))
                .await;
            let Some(space_id) = space.ok().and_then(|v| {
                v.get("space_id")
                    .and_then(|s| s.as_str())
                    .map(str::to_string)
            }) else {
                return;
            };
            let created = client
                .call(
                    "create_chat",
                    serde_json::json!({
                        "space_id": space_id,
                        "cwd": path,
                        "title": title,
                        "harness": harness,
                        "model": model,
                        "reasoning": effort,
                        "permission": permission,
                        "plan_mode": plan_mode,
                    }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                this.state.record_created_space(&space_id, &path);
                this.projects.picked = Some(id.clone());
                if let Some(chat_id) = created.ok().and_then(|v| {
                    v.get("chat_id")
                        .and_then(|s| s.as_str())
                        .map(str::to_string)
                }) {
                    this.projects.record_chat(&chat_id, &id, Vec::new());
                    let now = AppState::now_ms();
                    let chat = this.state.chats.entry(chat_id.clone()).or_insert_with(|| {
                        crate::state::ChatItem::test(
                            &chat_id,
                            &space_id,
                            &title,
                            keel_proto::ChatStatus::Idle,
                            now,
                            now,
                        )
                    });
                    chat.harness = harness;
                    chat.model = model;
                    chat.reasoning = effort;
                    chat.reasoning_known = true;
                    chat.permission = permission;
                    this.leave_project_home();
                    this.state.open_or_focus_tab(&chat_id);
                }
                cx.notify();
            });
        })
        .detach();
        "ok".into()
    }

    pub(super) fn project_target_ready(&self) -> bool {
        let Some(id) = self.projects.home.as_deref() else {
            return false;
        };
        let Some(primary) = self.projects.store.project(id).and_then(Project::primary) else {
            return false;
        };
        self.client.is_some()
            && self.projects.picked.as_deref() == Some(id)
            && self.current_chat.is_none()
            && self.state.target_space_for_new_session().is_some_and(|s| {
                !self.state.is_scratch_space(&s) && paths_eq(&s.path, &primary.path)
            })
            && Path::new(&primary.path).is_dir()
    }

    fn open_project_home(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(path) = self
            .projects
            .store
            .project(id)
            .and_then(Project::primary)
            .map(|f| f.path.clone())
        else {
            return;
        };
        self.enter_main_page(crate::view::main_route::MainPage::ProjectHome);
        self.state.active_tab = None;
        self.projects.previous_target = Some(PreviousTarget {
            space: self.state.target_space_for_new_session().map(|s| s.id),
            project: self.projects.picked.clone(),
            branch: self
                .state
                .selected_branch
                .clone()
                .filter(|_| self.state.branch_manual),
        });
        self.projects.title_edit = None;
        self.projects.home = Some(id.to_owned());
        self.projects.picked = Some(id.to_owned());
        self.projects.close_scope();
        self.projects.home_motion = None;
        self.projects.home_folded = self
            .projects
            .folder_preferences
            .get(id)
            .copied()
            .unwrap_or_else(|| !self.project_chats(id).is_empty());
        self.projects.status.clear();
        self.refresh_folder_status(cx);
        self.set_project_home_target(path, cx);
    }

    fn make_home_folder_primary(
        &mut self,
        alias: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let id = self.projects.home.as_deref().ok_or("No project open.")?;
        let index = self
            .projects
            .store
            .projects
            .iter()
            .position(|p| p.id == id)
            .ok_or("Project unavailable.")?;
        let folders = &mut self.projects.store.projects[index].folders;
        let ix = folders
            .iter()
            .position(|f| f.alias == alias)
            .ok_or("Folder unavailable.")?;
        if ix == 0 {
            return Ok(());
        }
        let path = folders[ix].path.clone();
        if !Path::new(&path).is_dir() {
            self.projects.status.remove(&norm_path(&path));
            self.refresh_folder_status(cx);
            return Err("That folder is no longer available.");
        }
        folders[..=ix].rotate_right(1);
        if self.projects.write_store(&self.projects.store).is_err() {
            self.projects.store.projects[index].folders[..=ix].rotate_left(1);
            return Err("Couldn’t save the main folder. Try again.");
        }
        self.projects.close_scope();
        self.set_project_home_target(path, cx);
        Ok(())
    }

    fn set_project_home_target(&mut self, path: String, cx: &mut Context<Self>) {
        self.create_error = None;
        self.state.new_chat_space = self
            .state
            .spaces
            .values()
            .find(|s| {
                !s.tombstoned
                    && s.device_id == self.state.local_device_id
                    && paths_eq(&s.path, &path)
            })
            .map(|s| s.id.clone());
        self.state.new_chat_no_project = self.state.new_chat_space.is_none();
        self.state.reset_branch_for_folder();
        if self.state.new_chat_space.is_none() {
            self.use_folder_for_new_chat(path, cx);
        }
        cx.notify();
    }

    fn dev_project_home(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        if arg == "off" {
            self.leave_project_home();
            return "ok".into();
        }
        let Some(project) = (if arg.is_empty() {
            self.projects.store.projects.first()
        } else {
            self.projects.find(arg)
        })
        .cloned() else {
            return "error: no such project".into();
        };
        self.open_project_home(&project.id, cx);
        "ok".into()
    }

    fn dev_project_unfold(&mut self, arg: &str, open: bool) -> String {
        let id = if arg.is_empty() {
            self.projects.store.projects.first().map(|p| p.id.clone())
        } else {
            self.projects.find(arg).map(|p| p.id.clone())
        };
        let Some(id) = id else {
            return "error: no such project".into();
        };
        if open {
            self.projects.unfolded.insert(id.clone());
        } else {
            self.projects.unfolded.remove(&id);
        }
        self.sidebar_folds.remove(&format!("p:{id}"));
        "ok".into()
    }

    fn dev_project_scope(&mut self, cx: &mut Context<Self>) -> String {
        let chat = self.current_chat.as_deref();
        let cwd = self.mention_root();
        if self
            .projects
            .scope_project_id(chat, cwd.as_deref())
            .is_none()
        {
            return "error: no project in scope".into();
        }
        self.set_picker(None, cx);
        self.show_permission_menu = false;
        self.projects.scope_open = true;
        "ok".into()
    }

    fn refresh_folder_status(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.projects.home.clone() else {
            return;
        };
        self.refresh_project_folders(&id, cx);
    }

    /// Branch and change count for each folder of `id`, once.
    pub(super) fn refresh_project_folders(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(paths) = self.projects.store.project(id).map(|p| {
            p.folders
                .iter()
                .map(|f| norm_path(&f.path))
                .collect::<Vec<_>>()
        }) else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        for path in paths {
            if self.projects.status.contains_key(&path)
                || !self.projects.status_wait.insert(path.clone())
            {
                continue;
            }
            let client = client.clone();
            cx.spawn(async move |this, cx| {
                let res = client
                    .call("folder_status", serde_json::json!({ "cwd": path }))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.projects.status_wait.remove(&path);
                    this.projects.status.insert(path, status_from(res));
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn project_picker_rows(&self, t: Tokens, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let query = self.picker_query.to_lowercase();
        let mut rows: Vec<AnyElement> = vec![menu_label("Projects", t).into_any_element()];
        for project in &self.projects.store.projects {
            if !query.is_empty()
                && !project.name.to_lowercase().contains(&query)
                && !project.folders.iter().any(|f| f.alias.contains(&query))
            {
                continue;
            }
            let id = project.id.clone();
            let path = project
                .primary()
                .map(|f| f.path.clone())
                .unwrap_or_default();
            let aliases = project
                .folders
                .iter()
                .map(|f| f.alias.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let n = project.folders.len();
            let row = menu_item(
                format!("project-{id}"),
                t,
                true,
                self.projects.picked.as_deref() == Some(id.as_str()),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(c(t.text))
                    .child(project.name.clone()),
            )
            .child(faint(
                format!(
                    "{n} {} · {aliases}",
                    if n == 1 { "folder" } else { "folders" }
                ),
                t,
            ))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.projects.instant = false;
                this.projects.picked = Some(id.clone());
                this.projects.close_sheet();
                this.set_picker(None, cx);
                if !path.is_empty() {
                    this.use_folder_for_new_chat(path.clone(), cx);
                }
            }));
            rows.push(row.into_any_element());
        }
        rows.push(
            menu_action("project-new", Icon::Plus.el(zpx(14.)), false, t)
                .text_color(c(t.text_muted))
                .child("New project")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.projects.instant = false;
                    this.set_picker(None, cx);
                    this.open_project_modal(window, cx);
                }))
                .into_any_element(),
        );
        rows.push(menu_separator(t).into_any_element());
        rows
    }

    pub(super) fn open_project_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_picker(None, cx);
        self.projects.instant = false;
        self.begin_sheet("", Vec::new(), window, cx);
        self.project_modal_gen = self.project_modal_gen.wrapping_add(1);
        self.project_modal_open = true;
        self.project_modal_leaving = None;
        cx.notify();
    }

    pub(super) fn dismiss_project_modal(&mut self, cx: &mut Context<Self>) {
        if self.project_modal_open {
            self.project_modal_open = false;
            let m_gen = self.project_modal_gen;
            self.project_modal_leaving = Some(m_gen);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::FAST + std::time::Duration::from_millis(30))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.project_modal_leaving == Some(m_gen) {
                        this.project_modal_leaving = None;
                        this.projects.close_sheet();
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        }
    }

    pub(super) fn render_project_modal(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (leaving, modal_gen) = match (self.project_modal_open, self.project_modal_leaving) {
            (true, _) => (false, self.project_modal_gen),
            (false, Some(n)) => (true, n),
            _ => return None,
        };
        let Some(sheet) = &self.projects.sheet else {
            return None;
        };

        // Ensure text inputs have proper theme styling so placeholders and carets render clearly.
        sheet.name.update(cx, |s, _cx| {
            s.set_editor_style(super::editor_style(t));
        });
        for row in &sheet.rows {
            row.alias.update(cx, |s, _cx| {
                s.set_editor_style(super::editor_style(t));
            });
            row.letter.update(cx, |s, _cx| {
                s.set_editor_style(super::editor_style(t));
            });
        }

        let reduced = self.reduced();
        let name_str = input_text(&sheet.name, cx);
        let can_create = !name_str.trim().is_empty() && !sheet.rows.is_empty();

        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(project_mark(t, 36.))
            .child(
                div()
                    .flex_1()
                    .text_size(zpx(20.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .child("New project"),
            )
            .child(
                project_action(div().id("project-modal-close-x"), "Close new project", t)
                    .size(zpx(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::style::r_sm())
                    .text_color(c(t.text_faint))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(t.text)))
                    .hover_fade(c(t.hover), Some(c(t.selected)))
                    .child(Icon::Close.sized(crate::icons::IconSize::Xs))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.dismiss_project_modal(cx);
                    })),
            );

        let section_label = |text: &'static str| {
            div()
                .t_small()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(c(t.text_muted))
                .child(text)
        };
        let name_label = section_label("Project name");

        let name_focused =
            gpui::Focusable::focus_handle(sheet.name.read(cx), cx).is_focused(window);
        let name_field = div()
            .h(zpx(40.))
            .px_3()
            .flex()
            .flex_row()
            .items_center()
            .rounded(zpx(9.))
            .border_1()
            .border_color(if name_focused {
                c(t.info).blend(c(t.text).opacity(0.14))
            } else {
                c(t.border)
            })
            .bg(c(t.surface))
            .when(!name_focused, |d| {
                d.hover(|s| s.border_color(c(t.text_faint)))
            })
            .w_full()
            .t_body()
            .text_color(c(t.text))
            .child(div().flex_1().min_w_0().child(sheet.name.clone()));

        let mut recent: Vec<_> = self
            .state
            .spaces
            .values()
            .filter(|space| {
                !space.tombstoned
                    && space.device_id == self.state.local_device_id
                    && !self.state.is_scratch_space(space)
                    && !sheet
                        .rows
                        .iter()
                        .any(|row| paths_eq(&row.path, &space.path))
            })
            .collect();
        recent.sort_by_key(|space| std::cmp::Reverse(space.created_at));
        let folders_header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(section_label(
                if sheet.rows.is_empty() && recent.is_empty() {
                    "Folders"
                } else if sheet.rows.is_empty() {
                    "Recent folders"
                } else {
                    "Included folders"
                },
            ))
            .child(
                project_action(
                    div().id(if sheet.rows.is_empty() {
                        "project-modal-add-folder-empty"
                    } else {
                        "project-modal-add-another"
                    }),
                    "Choose folders",
                    t,
                )
                .flex()
                .items_center()
                .h(zpx(28.))
                .px_2()
                .gap_1()
                .rounded(zpx(7.))
                .cursor_pointer()
                .text_color(c(t.text))
                .t_small()
                .bg(c(t.hover))
                .hover(|s| s.bg(c(t.selected)))
                .child(Icon::Plus.el(zpx(13.)))
                .child("Add folders…")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.pick_sheet_folder(window, cx)
                })),
            );
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, row) in sheet.rows.iter().enumerate() {
            let path = row.path.clone();
            let editing = sheet.editing.as_ref() == Some(&path);
            let alias = input_text(&row.alias, cx);
            let line = div()
                .id(("project-modal-folder", ix))
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_2()
                .rounded(zpx(9.))
                .bg(c(t.surface))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Icon::Folder.el(zpx(16.)).text_color(c(if ix == 0 {
                            t.info
                        } else {
                            t.text_muted
                        })))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    faint(format!("@{alias}"), t)
                                        .t_body()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(c(t.text)),
                                )
                                .child(faint(display_path(&row.path), t).t_caption()),
                        )
                        .when(ix == 0, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .t_caption()
                                    .text_color(c(t.info).blend(c(t.text).opacity(0.25)))
                                    .child("Chats start here"),
                            )
                        })
                        .when(ix > 0, |d| {
                            d.child(
                                project_action(
                                    div().id(("project-modal-primary", ix)),
                                    format!("Start chats in {alias}"),
                                    t,
                                )
                                .px_1p5()
                                .py_1()
                                .rounded(zpx(6.))
                                .hover_fade(c(t.hover), None)
                                .cursor_pointer()
                                .t_small()
                                .text_color(c(t.text_muted))
                                .hover(|s| s.text_color(c(t.text)))
                                .child("Start here")
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, window, cx| {
                                        this.make_sheet_folder_primary(ix, window, cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            project_action(
                                div().id(("project-modal-edit", ix)),
                                format!("Edit alias for {alias}"),
                                t,
                            )
                            .size(zpx(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(zpx(6.))
                            .hover_fade(c(t.hover), None)
                            .keel_tooltip(move |_, cx| {
                                cx.new(|_| {
                                    super::tooltip::Tip::new(
                                        if editing {
                                            "Done"
                                        } else {
                                            "Edit alias and letter"
                                        },
                                        t,
                                    )
                                })
                                .into()
                            })
                            .cursor_pointer()
                            .t_small()
                            .text_color(c(t.text_muted))
                            .hover(|s| s.text_color(c(t.text)))
                            .child((if editing { Icon::Check } else { Icon::PenLine }).el(zpx(14.)))
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| {
                                    if let Some(sheet) = &mut this.projects.sheet {
                                        sheet.editing = (!editing).then(|| path.clone());
                                        if !editing && let Some(row) = sheet.rows.get(ix) {
                                            row.alias.update(cx, |s, cx| s.focus(window, cx));
                                        }
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            project_action(
                                div().id(("project-modal-remove", ix)),
                                format!("Remove {alias}"),
                                t,
                            )
                            .size(zpx(23.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(c(t.text_muted))
                            .hover(|s| s.text_color(c(t.danger)))
                            .child(Icon::Close.el(zpx(12.)))
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| {
                                    this.remove_sheet_folder(ix, window, cx);
                                },
                            )),
                        ),
                )
                .when(editing, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(section_label("Alias"))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px_2()
                                    .py_1()
                                    .rounded(crate::style::r_sm())
                                    .bg(c(t.input))
                                    .child(row.alias.clone()),
                            )
                            .child(section_label("Letter"))
                            .child(
                                div()
                                    .w(zpx(44.))
                                    .px_2()
                                    .py_1()
                                    .rounded(crate::style::r_sm())
                                    .bg(c(t.input))
                                    .child(row.letter.clone()),
                            ),
                    )
                });
            rows.push(line.into_any_element());
        }
        if !recent.is_empty() {
            if !sheet.rows.is_empty() {
                rows.push(
                    div()
                        .mt_2()
                        .mb_1()
                        .child(section_label("Recent folders"))
                        .into_any_element(),
                );
            }
            for (ix, space) in recent.into_iter().take(3).enumerate() {
                let path = space.path.clone();
                rows.push(
                    project_action(
                        div().id(("project-recent", ix)),
                        format!("Add {}", space.name),
                        t,
                    )
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(zpx(42.))
                    .px_2()
                    .rounded(zpx(9.))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), Some(c(t.selected)))
                    .child(
                        div()
                            .size(zpx(28.))
                            .rounded(zpx(7.))
                            .bg(c(t.hover))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::Folder.el(zpx(15.)).text_color(c(t.text_muted))),
                    )
                    .child(
                        faint(space.name.clone(), t)
                            .max_w(gpui::relative(0.42))
                            .t_body()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c(t.text)),
                    )
                    .child(faint(display_path(&path), t).flex_1().t_caption())
                    .child(Icon::Plus.el(zpx(14.)).text_color(c(t.text_muted)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.push_sheet_folder(path.clone(), window, cx);
                        cx.notify();
                    }))
                    .into_any_element(),
                );
            }
        } else if sheet.rows.is_empty() {
            rows.push(
                faint("Choose folders or drop them here to get started.", t).into_any_element(),
            );
        }
        let folders_content = div()
            .id("project-sheet-folders")
            .max_h(
                (window.viewport_size().height - zpx(326.))
                    .max(zpx(88.))
                    .min(zpx(316.)),
            )
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .children(rows);

        let cancel_btn = project_action(
            text_button("project-modal-cancel", "Cancel", t),
            "Cancel",
            t,
        )
        .h(zpx(33.))
        .px_3()
        .py_0()
        .flex()
        .items_center()
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.dismiss_project_modal(cx);
        }));

        let create_base = div()
            .id("project-modal-create")
            .flex_none()
            .h(zpx(33.))
            .px_3()
            .flex()
            .items_center()
            .rounded(zpx(9.))
            .t_small()
            .font_weight(gpui::FontWeight::MEDIUM)
            .child("Create project");
        // Disabled reads as quiet text on a faint fill, not a grey block.
        let create_btn = if can_create {
            project_action(create_base, "Create project", t)
                .bg(c(t.accent))
                .text_color(c(t.text_on_accent))
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .active(|s| s.opacity(crate::style::PRESS_OPACITY))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.commit_sheet(cx);
                    cx.notify();
                }))
        } else {
            create_base.bg(c(t.hover)).text_color(c(t.text_faint))
        };

        let card = div()
            .id(("project-modal-card", modal_gen as usize))
            .w(zpx(480.))
            .max_w(gpui::relative(0.92))
            .p_5()
            .rounded(zpx(18.))
            .bg(c(t.floating))
            .border_1()
            .border_color(c(t.border))
            .floating_surface(t)
            .shadow(crate::style::elevation_modal(t))
            .flex()
            .flex_col()
            .gap_4()
            .cursor_default()
            .drag_over::<gpui::ExternalPaths>(move |s, _, _, _| s.border_color(c(t.info)))
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    for path in paths.paths() {
                        this.push_sheet_folder(path.to_string_lossy().into_owned(), window, cx);
                    }
                    cx.notify();
                }),
            )
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(name_label)
                    .child(name_field),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(folders_header)
                    .child(folders_content),
            )
            .when_some(self.projects.sheet_error.clone(), |d, err| {
                d.child(
                    div()
                        .px_3()
                        .py_1p5()
                        .rounded(crate::style::r_sm())
                        .bg(c(t.hover))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .t_small()
                        .text_color(c(t.warning))
                        .child(Icon::Alert.el(zpx(12.)))
                        .child(err),
                )
            })
            .child(
                div()
                    .border_t_1()
                    .border_color(c(t.border))
                    .pt_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .t_caption()
                            .text_color(c(t.text_faint))
                            .child("Drag folders here"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(cancel_btn)
                            .child(create_btn),
                    ),
            );

        let card_motion = crate::motion::modal_card(
            card,
            (
                if leaving {
                    "project-modal-card-out"
                } else {
                    "project-modal-card-in"
                },
                modal_gen as usize,
            ),
            leaving,
            reduced,
        );

        let scrim = div()
            .id(("project-modal-scrim", modal_gen as usize))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .when(!leaving, |el| {
                el.cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.dismiss_project_modal(cx);
                    }))
            })
            .child(card_motion);
        let scrim = crate::motion::modal_scrim(
            scrim,
            (
                if leaving {
                    "project-modal-scrim-out"
                } else {
                    "project-modal-scrim-in"
                },
                modal_gen as usize,
            ),
            leaving,
            reduced,
        );

        Some(gpui::deferred(scrim).with_priority(3))
    }

    pub(super) fn render_delete_projects_modal(
        &mut self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (target, leaving, modal_gen) = match (
            &self.confirming_delete_projects,
            &self.delete_projects_confirm_leaving,
        ) {
            (Some(target), _) => (target, false, self.delete_projects_confirm_gen),
            (None, Some((n, target))) => (target, true, *n),
            _ => return None,
        };
        let (heading, detail, action) = match target {
            ProjectRemoval::Projects(ids) => {
                let heading = match ids.as_slice() {
                    [one] => {
                        let name = self
                            .projects
                            .store
                            .project(one)
                            .map(|p| p.name.as_str())
                            .unwrap_or("project");
                        format!("Delete “{name}”?")
                    }
                    many => format!("Delete {} projects?", many.len()),
                };
                (heading, "Chats and folders will stay in Keel. Only the project groupings will be removed.".to_string(), "Delete")
            }
            ProjectRemoval::Folder {
                name, folder, next, ..
            } => {
                let mut detail = "Your files and existing chats will stay in place.".to_string();
                if let Some(next) = next {
                    detail.push_str(&format!(" New chats will start in “{next}”."));
                }
                (
                    format!("Remove “{}” from “{name}”?", folder.alias),
                    detail,
                    "Remove folder",
                )
            }
        };
        let reduced = self.reduced();
        let card = div()
            .id(("delete-projects-modal-card", modal_gen as usize))
            .w(zpx(380.))
            .max_w(gpui::relative(0.9))
            .p_4()
            .rounded(crate::style::r_lg())
            .bg(c(t.floating))
            .border_1()
            .border_color(c(t.border))
            .shadow(crate::style::elevation_modal(t))
            .flex()
            .flex_col()
            .gap_3()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(
                div()
                    .t_title()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .child(heading),
            )
            .child(div().t_body().text_color(c(t.text_muted)).child(detail))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        project_action(
                            text_button("cancel-delete-projects-btn", "Cancel", t),
                            "Cancel",
                            t,
                        )
                        .px_3()
                        .py_1p5()
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.dismiss_delete_projects_confirm(cx),
                        )),
                    )
                    .child(
                        project_action(
                            filled_button("confirm-delete-projects-btn", action, t.danger, t),
                            action,
                            t,
                        )
                        .px_3()
                        .py_1p5()
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                if !leaving && this.delete_projects_confirm_gen == modal_gen {
                                    this.confirm_project_removal(cx);
                                }
                            },
                        )),
                    ),
            );
        let card = crate::motion::modal_card(
            card,
            (
                if leaving {
                    "delete-projects-modal-out"
                } else {
                    "delete-projects-modal-in"
                },
                modal_gen as usize,
            ),
            leaving,
            reduced,
        );
        Some(
            gpui::deferred(crate::motion::modal_scrim(
                div()
                    .id(("delete-projects-modal-scrim", modal_gen as usize))
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.dismiss_delete_projects_confirm(cx);
                    }))
                    .child(card),
                (
                    if leaving {
                        "delete-projects-scrim-out"
                    } else {
                        "delete-projects-scrim-in"
                    },
                    modal_gen as usize,
                ),
                leaving,
                reduced,
            ))
            .with_priority(3),
        )
    }

    fn pick_sheet_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add folders".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    for path in paths {
                        this.push_sheet_folder(path.to_string_lossy().into_owned(), window, cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn render_project_header(
        &mut self,
        project: Project,
        open: bool,
        _first: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let id = project.id.clone();
        let reduced = self.reduced() || self.projects.instant;
        let group = format!("project-h-{id}");
        let home_open = self.projects.home.as_deref() == Some(id.as_str());
        let toggle_id = id.clone();
        let in_select = self.project_select_mode || !self.selected_projects.is_empty();
        let selected = self.selected_projects.contains(&id);
        let select_gen = self.project_select_mode_gen;
        let select_leaving = self.project_select_leaving.is_some();
        let urgent = self
            .project_chats(&id)
            .into_iter()
            .filter_map(|(cid, _, _)| self.state.chats.get(&cid))
            .map(|item| {
                keel_proto::display_status(item.status, item.last_seen_at, AppState::now_ms())
            })
            .find(|s| {
                *s == keel_proto::DisplayStatus::AwaitingInput
                    || *s == keel_proto::DisplayStatus::Running
            })
            .unwrap_or(keel_proto::DisplayStatus::Idle);
        let show_mark = super::sidebar::header_shows_status(
            urgent,
            self.visible_project_chats(&id)
                .into_iter()
                .map(|(_, status)| status),
        );
        let collapsed = !open;
        let chevron = self.render_fold_chevron(&format!("p:{id}"), collapsed);
        div()
            .id(ElementId::Name(format!("project-header-{id}").into()))
            .flex_none()
            .child(
                div()
                    .id(ElementId::Name(group.clone().into()))
                    .hover_probe(group.clone())
                    .group(group.clone())
                    .role(gpui::Role::Button)
                    .aria_label(project.name.clone())
                    .aria_expanded(open)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(super::controls::settings_focus_outline(t)))
                    .h(zpx(super::sidebar::SECTION_HEADER_HEIGHT))
                    .px(zpx(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .rounded(zpx(7.))
                    .when(home_open, |d| d.bg(c(t.selected)))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), Some(c(t.selected)))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if in_select {
                            this.toggle_project_selection(&toggle_id, cx);
                        } else {
                            this.toggle_project_fold(&toggle_id, !event.is_keyboard(), cx);
                        }
                    }))
                    .child(if in_select {
                        super::sidebar::check_circle(
                            selected,
                            t,
                            &id,
                            select_gen,
                            0,
                            select_leaving,
                            reduced,
                        )
                    } else {
                        div()
                            .id(ElementId::Name(format!("project-side-fold-{id}").into()))
                            .size(zpx(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(super::sidebar::sidebar_meta_color(t))
                            .child(chevron)
                            .into_any_element()
                    })
                    .child(
                        div()
                            .size(zpx(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(super::sidebar::sidebar_space_color(t))
                            .child(Icon::ProjectLayers.el(zpx(13.))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(zpx(13.))
                            .line_height(zpx(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(super::sidebar::sidebar_space_color(t))
                            .group_hover(group.clone(), |s| s.text_color(c(t.text)))
                            .child(project.name),
                    )
                    .when(!in_select, |d| {
                        d.when(collapsed && show_mark, |d| {
                            d.children(status_dot(urgent, &format!("project-{id}"), t, reduced))
                        })
                        .child(reveal_on_hover(
                            "project-home-reveal",
                            group,
                            if home_open { 1. } else { 0. },
                            1.,
                            div().flex_none().child(
                                super::sidebar::header_button(
                                    format!("project-home-{id}"),
                                    Icon::AppWindow,
                                    t,
                                )
                                .keel_tooltip(move |_, cx| {
                                    cx.new(|_| super::tooltip::Tip::new("Project home", t))
                                        .into()
                                })
                                .on_click(cx.listener({
                                    let id = id.clone();
                                    move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.projects.instant = false;
                                        this.projects.folder_card = None;
                                        this.projects.folder_card_suppressed = Some(id.clone());
                                        this.open_project_home(&id, cx);
                                    }
                                })),
                            ),
                        ))
                    })
                    .on_hover(cx.listener({
                        let id = id.clone();
                        move |this, on: &bool, window, cx| {
                            let y = f32::from(window.mouse_position().y);
                            this.hover_project_folders(&id, y, *on, cx);
                        }
                    })),
            )
    }

    /// Folder detail for the project under the pointer. Same surface as the
    /// session summary card, held just long enough to cross onto it.
    pub(super) fn render_project_folder_card(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.state.ui_settings.sidebar_collapsed {
            self.projects.folder_card = None;
            return None;
        }
        let (id, anchor_y, since, left, delay, warm) = {
            let card = self.projects.folder_card.as_ref()?;
            (
                card.id.clone(),
                card.y,
                card.since,
                card.left,
                card.delay(),
                card.warm,
            )
        };
        // Don't show redundant floating card if the project's own Home page is already active.
        if self.projects.home.as_deref() == Some(id.as_str()) {
            self.projects.folder_card = None;
            return None;
        }
        let elapsed = since.elapsed();
        if let Some(left) = left {
            // If the user already hovered out before the card ever became ripe, dismiss immediately.
            if elapsed < delay || left.elapsed() >= FOLDER_CARD_LEAVE {
                self.projects.folder_card = None;
                return None;
            }
            window.request_animation_frame();
        }
        let reduced = self.reduced();
        if elapsed < delay {
            window.request_animation_frame();
            return None;
        }
        let project = self.projects.store.project(&id)?.clone();
        let (appear, dx, dy) = if reduced {
            (1., 0., 0.)
        } else {
            let enter_x = if warm {
                1.
            } else {
                (elapsed.saturating_sub(delay).as_secs_f32() * 1000. / SUMMARY_ENTER_MS).min(1.)
            };
            let mut a = ease_out_strong(enter_x);
            let mut dx = -8. * (1. - a);
            let dy = -3. * (1. - a);
            if enter_x < 1. {
                window.request_animation_frame();
            }
            if let Some(left) = left {
                let exit_x =
                    (left.elapsed().as_secs_f32() / FOLDER_CARD_LEAVE.as_secs_f32()).clamp(0., 1.);
                let exit = ease_out(exit_x);
                a *= 1. - exit;
                dx -= 6. * exit;
            }
            (a, dx, dy)
        };
        if appear <= 0.005 {
            if left.is_some() {
                self.projects.folder_card = None;
            }
            return None;
        }
        let primary = project
            .primary()
            .map(|f| f.alias.clone())
            .unwrap_or_else(|| "the first folder".into());
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, folder) in project.folders.iter().enumerate() {
            let branch = self.projects.folder_branch_label(&folder.path);
            let changes = self.projects.folder_changes_label(&folder.path);
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(zpx(1.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .min_w_0()
                            .child(mark(mark_letter(folder), ix, t))
                            .child(
                                div()
                                    .flex_none()
                                    .t_small()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .child(folder.alias.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .t_small()
                                    .text_color(c(t.text_muted))
                                    .child(base_name(&folder.path)),
                            ),
                    )
                    .child(
                        div()
                            .pl(zpx(22.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(c(t.text_faint))
                                    .child(Icon::Branch.el(zpx(11.))),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .t_small()
                                    .text_color(c(t.text_muted))
                                    .child(branch),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .flex_none()
                                    .t_small()
                                    .text_color(c(t.text_faint))
                                    .child(changes),
                            ),
                    )
                    .into_any_element(),
            );
        }
        let sidebar_width = self.state.sidebar_width();
        Some(
            deferred(
                anchored()
                    .position(point(
                        px(sidebar_width + 8.) + zpx(dx),
                        px((anchor_y - 16.).max(8.)) + zpx(dy),
                    ))
                    .snap_to_window_with_margin(zpx(8.))
                    .child(
                        super::session_summary::hover_card_surface(t)
                            .id(ElementId::Name(format!("project-folder-card-{id}").into()))
                            .w(zpx(FOLDER_CARD_W))
                            .p(zpx(12.))
                            .flex()
                            .flex_col()
                            .gap(zpx(8.))
                            .opacity(appear)
                            .on_hover(cx.listener({
                                let id = id.clone();
                                move |this, on: &bool, window, cx| {
                                    let y = f32::from(window.mouse_position().y);
                                    this.set_folder_card(&id, y, None, Some(*on));
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .t_body()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(t.text))
                                    .child(project.name.clone()),
                            )
                            .child(div().t_small().text_color(c(t.text_muted)).child({
                                let n = project.folders.len();
                                let folders = if n == 1 {
                                    "1 folder".into()
                                } else {
                                    format!("{n} folders")
                                };
                                format!("{folders}. Chats start in {primary}.")
                            }))
                            .children(rows),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    /// Chat ids linked to any project or owned by a bot. They stay out of the folder and loose lists.
    pub(super) fn linked_chat_ids(&self) -> std::collections::HashSet<String> {
        let mut set: std::collections::HashSet<String> =
            self.projects.store.chats.keys().cloned().collect();
        for cid in self.bots.store.chat_ids() {
            set.insert(cid.to_string());
        }
        set
    }

    /// Sidebar order: project sessions, then folder sessions, then chats with neither.
    pub(super) fn sidebar_row_ids(&self) -> Vec<String> {
        let skip = self.linked_chat_ids();
        let sections = self
            .state
            .sidebar_sections_skipping(AppState::now_ms(), &skip);
        self.sidebar_order(&sections)
    }

    /// Share the exact visible sections with range selection. Recomputing
    /// them sorts the entire chat list again and can disagree at a time boundary.
    pub(super) fn sidebar_order(&self, sections: &[crate::state::SpaceSection]) -> Vec<String> {
        let mut rows = Vec::new();
        if self.state.space_filter.is_none() {
            for project in &self.projects.store.projects {
                rows.extend(
                    self.visible_project_chats(&project.id)
                        .into_iter()
                        .map(|(chat, _)| chat.id),
                );
            }
        }
        for section in sections {
            rows.extend(section.rows.iter().map(|(chat, _)| chat.id.clone()));
        }
        rows
    }

    /// Sessions of one project. Folded, only the active chat and anything waiting
    /// on you. Unfolded, the three most recent, so the list stays a list.
    pub(super) fn visible_project_chats(
        &self,
        id: &str,
    ) -> Vec<(keel_proto::AttentionChat, keel_proto::DisplayStatus)> {
        let now = AppState::now_ms();
        let active = self.state.active_tab.as_deref();
        let open = self.projects.unfolded.contains(id);
        let mut out = Vec::new();
        for (chat_id, _, _) in self.project_chats(id) {
            let Some(item) = self.state.chats.get(&chat_id) else {
                continue;
            };
            let status = keel_proto::display_status(item.status, item.last_seen_at, now);
            let pinned = status == keel_proto::DisplayStatus::AwaitingInput
                || active == Some(chat_id.as_str());
            if !open && !pinned {
                continue;
            }
            out.push((
                keel_proto::AttentionChat {
                    id: item.id.clone(),
                    space_id: item.space_id.clone(),
                    status: item.status,
                    last_message_at: item.last_message_at,
                    last_seen_at: item.last_seen_at,
                },
                status,
            ));
            if open && out.len() == SIDE_CHAT_CAP {
                break;
            }
        }
        out
    }

    fn hover_project_folders(
        &mut self,
        id: &str,
        y: f32,
        over_header: bool,
        cx: &mut Context<Self>,
    ) {
        if !over_header {
            if self.projects.folder_card_suppressed.as_deref() == Some(id) {
                self.projects.folder_card_suppressed = None;
            }
        } else if self.projects.folder_card_suppressed.as_deref() == Some(id) {
            return;
        }
        self.set_folder_card(id, y, Some(over_header), None);
        if over_header {
            self.refresh_project_folders(id, cx);
        }
        cx.notify();
    }
}

impl Projects {
    pub(super) fn set_folder_card(
        &mut self,
        id: &str,
        y: f32,
        over_header: Option<bool>,
        over_card: Option<bool>,
        now: std::time::Instant,
    ) {
        let leaving = over_header == Some(false) || over_card == Some(false);
        if leaving && self.folder_card.as_ref().is_none_or(|card| card.id != id) {
            return;
        }
        // If the pointer leaves the header before the card has even become visible (still within hover delay),
        // cancel the pending card immediately. No leave timer or ghost card.
        if over_header == Some(false) {
            if let Some(card) = &self.folder_card {
                if !card.over_card && now.saturating_duration_since(card.since) < card.delay() {
                    self.folder_card = None;
                    return;
                }
            }
        }
        let warm = self
            .folder_card_warm_at
            .is_some_and(|at| now.saturating_duration_since(at) < SUMMARY_WARM_WINDOW)
            || self
                .folder_card
                .as_ref()
                .is_some_and(|card| now.saturating_duration_since(card.since) >= card.delay());
        let card = self.folder_card.get_or_insert_with(|| FolderCard {
            id: id.to_string(),
            y,
            since: now,
            over_header: false,
            over_card: false,
            left: None,
            warm,
        });
        if card.id != id {
            *card = FolderCard {
                id: id.to_string(),
                y,
                since: now,
                over_header: false,
                over_card: false,
                left: None,
                warm,
            };
        }
        if over_header == Some(true) {
            card.y = y;
        }
        if let Some(on) = over_header {
            card.over_header = on;
        }
        if let Some(on) = over_card {
            card.over_card = on;
        }
        if card.over_header || card.over_card {
            card.left = None;
        } else if card.left.is_none() {
            card.left = Some(now);
            if now.saturating_duration_since(card.since) >= card.delay() {
                self.folder_card_warm_at = Some(now);
            }
        }
    }
}

impl FolderCard {
    fn delay(&self) -> Duration {
        if self.warm {
            Duration::ZERO
        } else {
            SUMMARY_HOVER_DELAY
        }
    }
}

impl KeelWindow {
    fn set_folder_card(
        &mut self,
        id: &str,
        y: f32,
        over_header: Option<bool>,
        over_card: Option<bool>,
    ) {
        self.projects
            .set_folder_card(id, y, over_header, over_card, std::time::Instant::now());
    }

    fn toggle_project_fold(&mut self, id: &str, from_pointer: bool, cx: &mut Context<Self>) {
        self.projects.instant = false;
        self.projects.folder_card = None;
        self.projects.folder_card_suppressed = Some(id.to_string());
        let open = self.projects.unfolded.contains(id);
        if open {
            self.projects.unfolded.remove(id);
        } else {
            self.projects.unfolded.insert(id.to_string());
        }
        let fold_key = format!("p:{id}");
        if from_pointer && !self.reduced() {
            self.animate_sidebar_fold(fold_key, !open);
        } else {
            self.sidebar_folds.remove(&fold_key);
        }
        cx.notify();
    }

    fn render_project_history(
        &mut self,
        project: &Project,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let chats = self.project_chats(&project.id);
        if chats.is_empty() {
            self.projects.home_search = None;
            return None;
        }
        if chats.len() > 8 && self.projects.home_search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats"));
            let sub = cx.subscribe_in(
                &input,
                window,
                |_, _, _: &gpui_base::input::InputEvent, _, cx| cx.notify(),
            );
            self.projects.home_search = Some((input, sub));
        }
        let mut query = String::new();
        let search = self.projects.home_search.as_ref().map(|(input, _)| {
            input.update(cx, |s, _| s.set_editor_style(super::editor_style(t)));
            query = input_text(input, cx).to_lowercase();
            let focused = gpui::Focusable::focus_handle(input.read(cx), cx).is_focused(window);
            let field = input.clone();
            div()
                .id("project-chat-search")
                .h(zpx(30.))
                .w(zpx(196.))
                .max_w(gpui::relative(0.55))
                .flex()
                .items_center()
                .gap_1p5()
                .px_2()
                .rounded(zpx(8.))
                .bg(c(t.surface))
                .border_1()
                .border_color(c(if focused { t.info } else { t.border }))
                .child(Icon::Search.el(zpx(14.)).text_color(c(t.text_muted)))
                .child(div().flex_1().min_w_0().t_small().child(input.clone()))
                .when(!query.is_empty(), |d| {
                    d.child(
                        project_action(div().id("project-chat-clear"), "Clear search", t)
                            .size(zpx(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .text_color(c(t.text_muted))
                            .hover(|s| s.bg(c(t.hover)).text_color(c(t.text)))
                            .child(Icon::Close.el(zpx(12.)))
                            .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                                field.update(cx, |s, cx| {
                                    s.set_value("", window, cx);
                                    s.focus(window, cx);
                                });
                                cx.notify();
                            })),
                    )
                })
        });

        let now = AppState::now_ms();
        let rows = chats
            .into_iter()
            .filter_map(|(chat_id, title, when)| {
                let item = self.state.chats.get(&chat_id)?;
                let status = keel_proto::display_status(item.status, item.last_seen_at, now);
                let preview = self.preview_detail(item, status);
                let scope = self.projects.scope_of(&project.id, Some(&chat_id));
                let label = if scope.is_empty() {
                    "All folders".to_string()
                } else {
                    let included = projects::in_scope(project, &scope);
                    if included.len() == 1 {
                        format!("@{}", included[0].alias)
                    } else {
                        format!("{} folders", included.len())
                    }
                };
                if !query.is_empty()
                    && !title.to_lowercase().contains(&query)
                    && !preview
                        .as_deref()
                        .is_some_and(|text| text.to_lowercase().contains(&query))
                    && !label.to_lowercase().contains(&query)
                {
                    return None;
                }
                let age = super::sidebar::compact_age(now, when).unwrap_or_default();
                let indicator = super::sidebar::session_indicator(
                    status,
                    &format!("home-{chat_id}"),
                    t,
                    self.reduced(),
                )
                .unwrap_or_else(|| {
                    div()
                        .text_color(c(t.text_muted))
                        .child(Icon::SidebarChats.el(zpx(15.)))
                });
                let tip = title.clone();
                Some(
                    project_action(
                        div().id(ElementId::Name(
                            format!("project-home-chat-{chat_id}").into(),
                        )),
                        title.clone(),
                        t,
                    )
                    .h(zpx(if preview.is_some() { 60. } else { 46. }))
                    .flex_none()
                    .px_2()
                    .ml(zpx(-8.))
                    .mr(zpx(-8.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded(zpx(9.))
                    .cursor_pointer()
                    .hover_fade(c(t.hover), Some(c(t.selected)))
                    .keel_tooltip(move |_, cx| {
                        cx.new(|_| super::tooltip::Tip::new(tip.clone(), t)).into()
                    })
                    .child(
                        div()
                            .size(zpx(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(indicator),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                faint(
                                    if title.trim().is_empty() {
                                        "Untitled chat".to_string()
                                    } else {
                                        title
                                    },
                                    t,
                                )
                                .t_body()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(c(t.text)),
                            )
                            .when_some(preview, |d, text| {
                                d.child(faint(text, t).text_color(c(t.text_muted)))
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(zpx(if project.folders.len() > 1 { 82. } else { 40. }))
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap_0p5()
                            .child(
                                div()
                                    .t_small()
                                    .tabular_figures()
                                    .text_color(c(t.text_muted))
                                    .child(age),
                            )
                            .when(project.folders.len() > 1, |d| {
                                d.child(faint(label, t).max_w_full().t_caption())
                            }),
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.leave_project_home();
                            this.state.open_or_focus_tab(&chat_id);
                            cx.notify();
                        },
                    )),
                )
            })
            .collect::<Vec<_>>();
        Some(
            div()
                .mt(zpx(28.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .pb_2()
                        .border_b_1()
                        .border_color(c(t.border).opacity(0.65))
                        .child(
                            div()
                                .t_body()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(t.text))
                                .child("Recent chats"),
                        )
                        .children(search),
                )
                .when(rows.is_empty(), |d| {
                    d.child(
                        div()
                            .py_4()
                            .t_body()
                            .text_color(c(t.text_muted))
                            .child("No matching chats"),
                    )
                })
                .children(rows)
                .into_any_element(),
        )
    }

    fn confirm_project_removal(&mut self, cx: &mut Context<Self>) {
        match self.confirming_delete_projects.clone() {
            Some(ProjectRemoval::Projects(ids)) => self.delete_projects(ids, cx),
            Some(ProjectRemoval::Folder { id, folder, .. }) => {
                self.dismiss_delete_projects_confirm(cx);
                if self.projects.home.as_ref() != Some(&id)
                    || self
                        .projects
                        .store
                        .project(&id)
                        .and_then(|p| p.folder(&folder.alias))
                        != Some(&folder)
                {
                    return;
                }
                match self.projects.remove_folder(&id, &folder.alias) {
                    Ok(Some(path)) => self.set_project_home_target(path, cx),
                    Ok(None) => {}
                    Err(message) => self.create_error = Some(message.into()),
                }
                cx.notify();
            }
            None => {}
        }
    }

    fn home_folder_actions(
        &self,
        project: &Project,
        ix: usize,
        group: String,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        const MENU: &str = "project-folder-actions";
        let f = &project.folders[ix];
        let alias = f.alias.clone();
        let open = self.projects.folder_menu.as_ref() == Some(&alias);
        let icon = div()
            .relative()
            .size(zpx(32.))
            .flex_none()
            .rounded(zpx(9.))
            .flex()
            .items_center()
            .justify_center()
            .bg(c(t.hover))
            .text_color(c(t.text_muted))
            .child(Icon::Folder.el(zpx(16.)));
        if project.folders.len() == 1 {
            return icon;
        }
        let button = project_action(
            div().id(("folder-actions", ix)),
            format!("Actions for {alias}"),
            t,
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(zpx(9.))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_color(c(t.text))
        .bg(c(t.surface))
        .child(
            div()
                .size_full()
                .rounded(zpx(9.))
                .bg(c(t.selected))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::Ellipsis.el(zpx(16.))),
        )
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .focus_visible(|s| {
            s.opacity(1.)
                .shadow(super::controls::settings_focus_outline(t))
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.menu_just_dismissed(MENU) {
                return;
            }
            this.set_picker(None, cx);
            this.projects.folder_menu = (!open).then(|| alias.clone());
            cx.notify();
        }));
        // Crossfade on the same fixed hit target. Hold the dots while the menu owns focus.
        let icon = icon.child(reveal_on_hover_curved(
            "folder-action-reveal",
            group,
            if open { 1. } else { 0. },
            1.,
            HOVER_IN,
            HOVER_OUT,
            button,
        ));
        if !open {
            return icon;
        }
        let mut items = Vec::new();
        if ix > 0
            && self
                .projects
                .status
                .get(&norm_path(&f.path))
                .is_some_and(|s| s.exists)
        {
            let alias = f.alias.clone();
            items.push(
                project_action(
                    menu_action("folder-main", Icon::Star.el(zpx(14.)), false, t),
                    "Make main",
                    t,
                )
                .child("Make main")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.projects.folder_menu = None;
                    if let Err(message) = this.make_home_folder_primary(&alias, cx) {
                        this.create_error = Some(message.into());
                    }
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        let removal = ProjectRemoval::Folder {
            id: project.id.clone(),
            name: project.name.clone(),
            folder: f.clone(),
            next: (ix == 0).then(|| project.folders[1].alias.clone()),
        };
        items.push(
            project_action(
                menu_action("folder-remove", Icon::Minus.el(zpx(14.)), true, t),
                "Remove folder",
                t,
            )
            .child("Remove folder")
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.projects.folder_menu = None;
                this.ask_project_removal(removal.clone(), cx);
            }))
            .into_any_element(),
        );
        let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.note_menu_dismissed(MENU);
            this.projects.folder_menu = None;
            cx.notify();
        });
        icon.child(
            div()
                .absolute()
                .top(gpui::relative(1.))
                .left_0()
                .child(floating_menu_at(
                    MENU,
                    t,
                    178.,
                    false,
                    None,
                    self.reduced(),
                    dismiss,
                    items,
                )),
        )
    }

    fn edit_project_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_base::input::InputEvent;
        let Some(project) = self
            .projects
            .home
            .as_deref()
            .and_then(|id| self.projects.store.project(id))
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Project name"));
        input.update(cx, |s, cx| {
            s.set_value(project.name.clone(), window, cx);
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        let sub =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.save_project_title(cx);
                        this.composer.update(cx, |s, cx| s.focus(window, cx));
                    }
                    InputEvent::Blur => this.save_project_title(cx),
                    _ => {}
                },
            );
        self.projects.title_edit = Some((input, sub));
        cx.notify();
    }

    fn save_project_title(&mut self, cx: &mut Context<Self>) {
        let Some((input, _)) = self.projects.title_edit.take() else {
            return;
        };
        if let Some(id) = self.projects.home.clone()
            && self
                .projects
                .rename_project(&id, &input_text(&input, cx))
                .is_err()
        {
            self.create_error = Some("Couldn’t save the project name. Try again.".into());
        }
        cx.notify();
    }

    pub(super) fn cancel_project_title_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.projects.title_edit.take().is_none() {
            return false;
        }
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
        true
    }

    fn project_title(&self, project: &Project, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let title = div()
            .h(zpx(32.))
            .min_w_0()
            .flex()
            .items_center()
            .text_size(zpx(26.))
            .line_height(zpx(32.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(c(t.text));
        if let Some((input, _)) = &self.projects.title_edit {
            input.update(cx, |s, _| s.set_editor_style(super::editor_style(t)));
            return title
                .id("project-title-input")
                .border_b_1()
                .border_color(c(t.info))
                .child(div().min_w_0().flex_1().child(input.clone()))
                .on_mouse_down_out(
                    cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                        this.save_project_title(cx)
                    }),
                )
                .into_any_element();
        }
        let group = "project-title";
        title
            .child(
                project_action(
                    div().id(group),
                    format!("Rename project {}", project.name),
                    t,
                )
                .hover_probe(group)
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .rounded(zpx(5.))
                .cursor_text()
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(project.name.clone()),
                )
                .child(reveal_on_hover(
                    "project-title-pencil",
                    group,
                    0.,
                    1.,
                    div()
                        .flex_none()
                        .text_color(c(t.text_muted))
                        .child(Icon::PenLine.el(zpx(14.))),
                ))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.edit_project_title(window, cx)
                })),
            )
            .into_any_element()
    }

    fn toggle_project_details(&mut self, animate: bool) {
        self.projects.folder_menu = None;
        let opening = self.projects.home_folded;
        self.projects.home_folded = !opening;
        if let Some(id) = self.projects.home.clone() {
            self.projects.folder_preferences.insert(id, !opening);
        }
        if !animate || self.reduced() {
            self.projects.home_motion = None;
        } else if let Some(motion) = &mut self.projects.home_motion {
            motion.reverse(std::time::Instant::now());
        } else {
            self.projects.home_motion = Some(FoldMotion::new(opening));
        }
    }

    fn project_details_progress(&mut self, window: &mut Window) -> (f32, f32) {
        if !self.reduced()
            && let Some(motion) = &mut self.projects.home_motion
        {
            let now = std::time::Instant::now();
            motion.start(now);
            if !motion.done(now) {
                window.request_animation_frame();
                return (motion.content(now), motion.chevron(now));
            }
        }
        self.projects.home_motion = None;
        let open = if self.projects.home_folded { 0. } else { 1. };
        (open, open)
    }

    pub(super) fn render_project_home(
        &mut self,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.refresh_folder_status(cx);
        let Some(id) = self.projects.home.clone() else {
            return div().into_any_element();
        };
        let Some(project) = self.projects.store.project(&id).cloned() else {
            return div().into_any_element();
        };
        let folded = self.projects.home_folded;
        let (progress, turn) = self.project_details_progress(window);
        let available =
            window.viewport_size().width - px(self.state.sidebar_width() * self.sidebar_open_now());
        let split = available >= zpx(944.);
        let composer = self.render_composer(t, window, true, cx).into_any_element();
        let branch_picker = self.project_branch_picker(t, window, cx);

        let missing = project.primary().is_some_and(|f| {
            self.projects
                .status
                .get(&norm_path(&f.path))
                .is_some_and(|s| !s.exists)
        });
        let chevron =
            Icon::ChevronDown
                .el(zpx(12.))
                .with_transformation(gpui::Transformation::rotate(gpui::percentage(
                    fold::chevron_turn(turn),
                )));
        let folders_header = project_action(
            div().id("project-home-folders-toggle"),
            if folded {
                "Show project folders"
            } else {
                "Hide project folders"
            },
            t,
        )
        .flex_none()
        .flex()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .h(zpx(32.))
        .rounded(zpx(9.))
        .border_1()
        .border_color(c(t.border))
        .cursor_pointer()
        .text_color(c(t.text_muted).blend(c(t.text).opacity(progress)))
        .bg(c(t.hover).opacity(progress))
        .active(|s| s.opacity(crate::style::PRESS_OPACITY))
        .hover(|s| s.bg(c(t.selected)).text_color(c(t.text)))
        .child(
            (if split && !folded {
                Icon::PanelRightActive
            } else {
                Icon::PanelRight
            })
            .el(zpx(15.)),
        )
        .child(
            div()
                .t_small()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child("Details"),
        )
        .child(chevron)
        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
            this.projects.instant = false;
            this.toggle_project_details(!event.is_keyboard());
            cx.notify();
        }));
        let n = project.folders.len();
        let stacked = split || available < zpx(570.);
        let row_height = if stacked { 80. } else { HOME_ROW_H };
        let rows = project.folders.iter().enumerate().map(|(ix, f)| {
            let is_main = ix == 0; // Project::primary() is the first folder.
            let key = norm_path(&f.path);
            let status = self.projects.status.get(&key);
            let branch = status.filter(|s| s.repo && s.exists).map(|s| {
                if s.branch.is_empty() {
                    "detached".to_string()
                } else {
                    s.branch.clone()
                }
            });
            let changes = status
                .map(|s| folder_changes_text(s.changes, s.repo, s.exists))
                .unwrap_or_else(|| "Checking…".into());
            let attention = status.is_some_and(|s| !s.exists || s.changes.unwrap_or_default() > 0);
            let clean = status.is_some_and(|s| s.exists && s.repo && s.changes == Some(0));
            let status_label = div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .t_small()
                .text_color(c(if attention { t.warning } else { t.text_muted }))
                .when(clean, |d| {
                    d.child(Icon::Check.el(zpx(12.)).text_color(c(t.success)))
                })
                .child(if clean { "Clean".to_string() } else { changes });
            let mut branch_label = branch.map(|name| {
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .text_color(c(t.text_muted))
                    .child(Icon::Branch.el(zpx(12.)).flex_none())
                    .child(faint(name, t).text_color(c(t.text_muted)))
            });
            let full_path = display_path(&f.path);
            let tooltip = if is_main {
                format!("New chats start in {full_path}")
            } else {
                full_path
            };
            let group = format!("home-folder-{ix}");
            let mut row = div()
                .id(("project-home-folder", ix))
                .hover_probe(group.clone())
                .h(zpx(row_height))
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .border_t_1()
                .border_color(c(t.border).opacity(0.6))
                .child(self.home_folder_actions(&project, ix, group, t, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    faint(f.alias.clone(), t)
                                        .t_body()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(c(t.text)),
                                )
                                .when(is_main, |d| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .px_1p5()
                                            .rounded(zpx(5.))
                                            .bg(c(t.info).opacity(0.12))
                                            .t_caption()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(c(t.info).blend(c(t.text).opacity(0.25)))
                                            .child("Main"),
                                    )
                                })
                                .when(!f.note.is_empty(), |d| {
                                    d.child(faint(f.note.clone(), t).t_caption())
                                }),
                        )
                        .child(
                            faint(display_path(&f.path), t)
                                .text_color(c(t.text_muted))
                                .id(("project-folder-path", ix))
                                .keel_tooltip(move |_, cx| {
                                    cx.new(|_| super::tooltip::Tip::new(tooltip.clone(), t))
                                        .into()
                                }),
                        )
                        .when(stacked, |d| d.children(branch_label.take())),
                );
            if stacked {
                row = row.child(status_label);
            } else {
                row = row
                    .child(
                        div()
                            .flex()
                            .w(gpui::relative(0.32))
                            .min_w_0()
                            .children(branch_label),
                    )
                    .child(div().w(zpx(94.)).flex().justify_end().child(status_label));
            }
            row
        });
        let list_h = row_height * n as f32;
        let list = div().flex().flex_col().children(rows);
        let add = project_action(div().id("project-home-add"), "Add folders", t)
            .h(zpx(30.))
            .px_2()
            .ml(zpx(-8.))
            .mr(zpx(-8.))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .rounded(crate::style::r_md())
            .t_small()
            .text_color(c(t.text_muted))
            .cursor_pointer()
            .hover(|s| s.text_color(c(t.text)))
            .hover_fade(c(t.hover), None)
            .child(
                div()
                    .w(zpx(14.))
                    .flex()
                    .justify_center()
                    .child(Icon::Plus.el(zpx(12.))),
            )
            .child("Add folder")
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.pick_home_folder(window, cx)),
            )
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                let Some(id) = this.projects.home.clone() else {
                    return;
                };
                for path in paths.paths() {
                    if path.is_dir() {
                        this.projects
                            .add_folder(&id, path.to_string_lossy().into_owned());
                    }
                }
                this.projects.status.clear();
                this.refresh_folder_status(cx);
                cx.notify();
            }));
        let history = self.render_project_history(&project, t, window, cx);
        let has_chats = history.is_some();
        let details = div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mb_2()
                    .child(
                        div()
                            .t_body()
                            .text_color(c(t.text))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Project folders"),
                    )
                    .child(add),
            )
            .child(list);
        let mut column = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .mb(zpx(24.))
                    .child(project_mark(t, 48.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(self.project_title(&project, t, cx))
                            .child(div().flex().ml(zpx(-6.)).child(branch_picker)),
                    )
                    .child(folders_header),
            )
            .when(missing, |d| {
                d.child(
                    div()
                        .mb_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .t_small()
                        .text_color(c(t.warning))
                        .child("Starting folder unavailable")
                        .child(
                            text_button("project-retry", "Retry", t).on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| this.open_project_home(&id, cx),
                            )),
                        ),
                )
            })
            .child(composer);
        // Clip full-size rows so paths and branch labels never reflow mid-fold.
        let details = details.flex_none().opacity(progress);
        let mut width = zpx(704.);
        let mut side = None;
        if progress > 0. {
            if split {
                width += (available.min(zpx(1040.)) - width) * progress;
                side = Some(
                    div()
                        .flex()
                        .flex_none()
                        .overflow_hidden()
                        .w(zpx((330. + 28.) * progress))
                        .child(
                            details
                                .ml(zpx(28.))
                                .w(zpx(330.))
                                .border_l_1()
                                .border_color(c(t.border))
                                .pl(zpx(22.)),
                        ),
                );
            } else {
                let height = zpx(32. + 30. + list_h) + gpui::rems(0.5).to_pixels(window.rem_size());
                column = column.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .when(progress < 1., |d| d.h(height * progress).overflow_hidden())
                        .child(details.mt(zpx(32.))),
                );
            }
        }
        column = column.children(history);
        div()
            .id("project-home")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .mx_auto()
                    .w_full()
                    .max_w(width)
                    .px(crate::view::main_route::workspace_gutter())
                    .pt(crate::view::main_route::workspace_header_top()
                        + if has_chats {
                            zpx(26.)
                        } else {
                            (window.viewport_size().height * 0.12).min(zpx(124.))
                        })
                    .pb(zpx(40.))
                    .flex()
                    .items_start()
                    .child(column)
                    .children(side),
            )
            .into_any_element()
    }

    fn pick_home_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.projects.home.clone() else {
            return;
        };
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add folders".into()),
        });
        let _ = window;
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                for path in paths {
                    this.projects
                        .add_folder(&id, path.to_string_lossy().into_owned());
                }
                this.projects.status.clear();
                this.refresh_folder_status(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn project_scope_chip(
        &mut self,
        t: Tokens,
        compact: u8,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let chat = self.current_chat.clone();
        let cwd = self.mention_root();
        let id = self
            .projects
            .scope_project_id(chat.as_deref(), cwd.as_deref())?;
        let project = self.projects.store.project(&id)?.clone();
        if self.projects.home.is_some() && project.folders.len() == 1 {
            return None;
        }
        let open = self.projects.scope_open;
        let aliases = self.projects.scope_aliases(&id, chat.as_deref());
        let n = if aliases.is_empty() {
            project.folders.len()
        } else {
            aliases.len()
        };
        let label = match compact {
            0 => {
                if aliases.len() == project.folders.len() {
                    "All folders".into()
                } else if aliases.len() > 2 {
                    format!("{n} folders")
                } else {
                    aliases.join(", ")
                }
            }
            1 => {
                if n == 1 {
                    aliases
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "1 folder".into())
                } else {
                    format!("{n} folders")
                }
            }
            _ => String::new(),
        };
        let phase = self.menu_phase("project-scope-menu", open, cx);
        let menu = phase.map(|leaving| {
            let scope = self.projects.scope_of(&id, chat.as_deref());
            let mut items: Vec<AnyElement> = vec![
                menu_label("Chat scope", t).into_any_element(),
                menu_item("project-scope-all", t, true, scope.is_empty())
                    .child(div().flex_1().child("All folders"))
                    .child(
                        div()
                            .flex_none()
                            .t_small()
                            .text_color(c(t.text_faint))
                            .child(project.folders.len().to_string()),
                    )
                    .on_click(cx.listener({
                        let id = id.clone();
                        let chat = chat.clone();
                        move |this, _: &ClickEvent, _, cx| {
                            this.projects.write_scope(&id, chat.as_deref(), Vec::new());
                            cx.notify();
                        }
                    }))
                    .into_any_element(),
                menu_separator(t).into_any_element(),
            ];
            for (ix, folder) in project.folders.iter().enumerate() {
                let on = aliases.iter().any(|a| a == &folder.alias);
                let alias = folder.alias.clone();
                items.push(
                    menu_item(format!("project-scope-{ix}"), t, ix != 0, on)
                        .child(Icon::Folder.el(zpx(14.)).text_color(c(t.text_muted)))
                        .child(faint(format!("@{alias}"), t).flex_1().text_color(c(t.text)))
                        .when(ix == 0, |d| {
                            d.child(faint("Always included", t).t_caption())
                        })
                        .on_click(cx.listener({
                            let id = id.clone();
                            let chat = chat.clone();
                            move |this, _: &ClickEvent, _, cx| {
                                this.projects
                                    .toggle_scope_alias(&id, chat.as_deref(), &alias);
                                cx.notify();
                            }
                        }))
                        .into_any_element(),
                );
            }
            items.push(menu_separator(t).into_any_element());
            items.push(
                div()
                    .px_2()
                    .pt_0p5()
                    .pb_1()
                    .t_small()
                    .text_color(c(t.text_faint))
                    .child("Mention other folders with @.")
                    .into_any_element(),
            );
            let dismiss = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.note_menu_dismissed("project-scope-menu");
                this.projects.scope_open = false;
                cx.notify();
            });
            floating_menu_at(
                "project-scope-menu",
                t,
                280.,
                self.projects.home.is_none(),
                leaving,
                self.reduced(),
                dismiss,
                items,
            )
        });
        let chip = project_action(
            div().id("project-scope-chip"),
            "Choose folders for this chat",
            t,
        )
        .h(zpx(26.))
        .px_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .rounded(crate::style::r_md())
        .t_small()
        .text_color(c(if open { t.text } else { t.text_muted }))
        .cursor_pointer()
        .when(open, |s| s.bg(c(t.selected)))
        .hover(|s| s.text_color(c(t.text)))
        .hover_fade(c(t.hover), None)
        .min_w_0()
        .overflow_hidden()
        .child(Icon::Folder.el(zpx(12.)).flex_none())
        .when(!label.is_empty(), |d| {
            d.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
        })
        .child(
            div()
                .flex_none()
                .text_color(c(t.text_faint))
                .child(Icon::ChevronDown.el(zpx(10.))),
        )
        .keel_tooltip(move |_, cx| {
            cx.new(|_| super::tooltip::Tip::new("Folders the agent works in", t))
                .into()
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.menu_just_dismissed("project-scope-menu") {
                return;
            }
            let next = !this.projects.scope_open;
            this.set_picker(None, cx);
            this.show_permission_menu = false;
            this.projects.scope_open = next;
            cx.notify();
        }));
        Some(
            div()
                .relative()
                .min_w_0()
                .flex_shrink(1.)
                .when_some(menu, |d, menu| {
                    if self.projects.home.is_some() {
                        d.child(
                            div()
                                .absolute()
                                .top(gpui::relative(1.))
                                .left_0()
                                .child(menu),
                        )
                    } else {
                        d.child(menu)
                    }
                })
                .child(chip)
                .into_any_element(),
        )
    }
}

fn display_path(path: &str) -> String {
    if let Some(home) = std::env::var_os("HOME") {
        let home = home.to_string_lossy();
        if let Some(rest) = norm_path(path).strip_prefix(home.as_ref()) {
            return format!("~{rest}");
        }
    }
    path.to_string()
}

fn status_from(res: Result<serde_json::Value, String>) -> FolderStatus {
    let Ok(v) = res else {
        return FolderStatus {
            branch: String::new(),
            changes: None,
            repo: false,
            exists: false,
        };
    };
    let exists = v.get("exists").and_then(|s| s.as_bool()).unwrap_or(true);
    let branch = v
        .get("branch")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    let detached = v
        .get("detached")
        .and_then(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let changes = v.get("changes").and_then(|s| s.as_u64()).map(|n| n as u32);
    let repo = changes.is_some() || !branch.is_empty() || detached.is_some();
    let branch = if branch.is_empty() {
        detached.unwrap_or_default()
    } else {
        branch
    };
    FolderStatus {
        branch,
        changes,
        repo,
        exists,
    }
}

/// Longest project name or id at the start of `arg`, and the text after it.
fn match_named<'a>(store: &'a projects::Projects, arg: &'a str) -> Option<(&'a Project, &'a str)> {
    let arg = arg.trim();
    let mut best: Option<(&Project, usize)> = None;
    for project in &store.projects {
        for key in [project.name.as_str(), project.id.as_str()] {
            if key.is_empty() {
                continue;
            }
            let hit = if arg.eq_ignore_ascii_case(key) {
                Some(key.len())
            } else if arg.len() > key.len()
                && arg.as_bytes().get(key.len()) == Some(&b' ')
                && arg[..key.len()].eq_ignore_ascii_case(key)
            {
                Some(key.len())
            } else {
                None
            };
            if let Some(n) = hit
                && best.as_ref().is_none_or(|(_, was)| n > *was)
            {
                best = Some((project, n));
            }
        }
    }
    best.map(|(project, n)| (project, arg[n..].trim_start()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A view over one two-folder project, `Resona` (`web` is primary).
    fn projects_with_resona(tag: &str) -> Projects {
        let temp = std::env::temp_dir().join(format!(
            "keel-test-projects-label-{}-{tag}",
            std::process::id()
        ));
        let mut projects = Projects::load(&temp);
        projects.store.projects = vec![Project {
            id: "p".into(),
            name: "Resona".into(),
            folders: vec![
                ProjectFolder {
                    path: "/r/web".into(),
                    alias: "web".into(),
                    ..Default::default()
                },
                ProjectFolder {
                    path: "/r/api".into(),
                    alias: "api".into(),
                    ..Default::default()
                },
            ],
            created_at: 0,
        }];
        projects
    }

    fn link_chat(projects: &mut Projects, chat: &str, project: &str) {
        projects.store.chats.insert(
            chat.into(),
            projects::ChatScope {
                project: project.into(),
                scope: Vec::new(),
            },
        );
    }

    #[test]
    fn removing_a_folder_preserves_links_and_restricted_scopes() {
        let mut projects = projects_with_resona("remove-folder");
        std::fs::create_dir_all(&projects.data_dir).unwrap();
        link_chat(&mut projects, "all", "p");
        link_chat(&mut projects, "limited", "p");
        projects.store.chats.get_mut("limited").unwrap().scope = vec!["api".into()];
        projects.draft_scope.insert("p".into(), vec!["api".into()]);
        projects.store.projects[0].folders.push(ProjectFolder {
            alias: "docs".into(),
            path: "/r/docs".into(),
            ..Default::default()
        });
        assert_eq!(projects.remove_folder("p", "api"), Ok(None));
        assert_eq!(projects.draft_scope["p"], ["web"]);
        let mut saved = Projects::load(&projects.data_dir);
        assert_eq!(saved.scope_aliases("p", Some("all")), ["web", "docs"]);
        assert_eq!(saved.scope_aliases("p", Some("limited")), ["web"]);
        assert_eq!(saved.remove_folder("p", "web"), Ok(Some("/r/docs".into())));
        assert!(saved.remove_folder("p", "docs").is_err());
        assert_eq!(saved.store.projects[0].primary().unwrap().alias, "docs");
        let _ = std::fs::remove_file(saved.data_dir.join(projects::FILE));
        let _ = std::fs::remove_dir(saved.data_dir);
    }

    #[test]
    fn a_chat_in_the_primary_folder_is_named_by_its_project() {
        let mut projects = projects_with_resona("primary");
        link_chat(&mut projects, "c1", "p");
        projects.picked = Some("p".into());
        assert_eq!(
            projects.folder_chip(Some("/r/web"), "fallback".into()),
            "Resona"
        );
        assert_eq!(
            projects.chat_project_label("c1", "/r/web").as_deref(),
            Some("Resona")
        );
        // A cwd that is not one of the project's folders falls back.
        assert_eq!(projects.chat_project_label("c1", "/elsewhere"), None);
    }

    #[test]
    fn a_chat_in_a_secondary_folder_names_the_alias() {
        let mut projects = projects_with_resona("secondary");
        link_chat(&mut projects, "c1", "p");
        projects.picked = Some("p".into());
        assert_eq!(
            projects.folder_chip(Some("/r/api"), "fallback".into()),
            "Resona · api"
        );
        assert_eq!(
            projects.chat_project_label("c1", "/r/api").as_deref(),
            Some("Resona · api")
        );
    }

    #[test]
    fn an_unlinked_chat_has_no_project_label() {
        let projects = projects_with_resona("unlinked");
        assert_eq!(projects.chat_project_label("c1", "/r/web"), None);
    }

    #[test]
    fn singular_folder_is_not_treated_as_a_project_for_scope_or_links() {
        let mut projects = projects_with_resona("singular-scope");
        link_chat(&mut projects, "linked", "p");

        // Unpicked singular folder (even when its path belongs to a project):
        // no scope chip, no project link, no multi-folder mention label.
        assert_eq!(projects.scope_project_id(None, Some("/r/web")), None);
        assert_eq!(projects.link_plan("/r/web"), None);
        assert_eq!(projects.mention_label(None, Some("/r/web")), None);
        assert_eq!(projects.folder_chip(Some("/r/web"), "web".into()), "web");

        // Existing unlinked chat in that same folder stays a singular folder.
        assert_eq!(
            projects.scope_project_id(Some("unlinked-chat"), Some("/r/web")),
            None
        );

        // Explicitly picking the project activates project scope, label, and link.
        projects.picked = Some("p".into());
        assert_eq!(
            projects.scope_project_id(None, Some("/r/web")).as_deref(),
            Some("p")
        );
        assert_eq!(projects.link_plan("/r/web"), Some(("p".into(), Vec::new())));
        assert_eq!(
            projects.mention_label(None, Some("/r/web")).as_deref(),
            Some("Files across Resona")
        );
        assert_eq!(projects.folder_chip(Some("/r/web"), "web".into()), "Resona");

        // Even with a project picked, an existing unlinked chat stays singular.
        assert_eq!(
            projects.scope_project_id(Some("unlinked-chat"), Some("/r/web")),
            None
        );
        // Existing linked chat keeps its project scope.
        assert_eq!(
            projects
                .scope_project_id(Some("linked"), Some("/r/web"))
                .as_deref(),
            Some("p")
        );
    }

    #[test]
    fn a_link_to_a_missing_project_has_no_label() {
        let mut projects = projects_with_resona("missing");
        link_chat(&mut projects, "c1", "gone");
        projects.picked = Some("gone".into());
        assert_eq!(projects.chat_project_label("c1", "/r/web"), None);
        assert_eq!(
            projects.folder_chip(Some("/r/web"), "fallback".into()),
            "fallback"
        );
    }

    #[test]
    fn project_home_can_limit_a_two_folder_chat_to_its_starting_folder() {
        let mut projects = projects_with_resona("home-scope");
        projects.home = Some("p".into());
        projects.toggle_scope_alias("p", None, "api");
        assert_eq!(projects.scope_aliases("p", None), vec!["web"]);
        assert_eq!(
            projects.link_plan("/r/web"),
            Some(("p".into(), vec!["web".into()]))
        );
        projects.toggle_scope_alias("p", None, "web");
        assert_eq!(projects.scope_aliases("p", None), vec!["web"]);
        projects.toggle_scope_alias("p", None, "api");
        assert_eq!(projects.link_plan("/r/web"), Some(("p".into(), vec![])));
        assert_eq!(projects.scope_aliases("p", None), vec!["web", "api"]);
    }

    #[test]
    fn folder_change_labels_stay_per_folder() {
        assert_eq!(folder_changes_text(None, true, true), "unknown");
        assert_eq!(folder_changes_text(Some(0), true, true), "clean");
        assert_eq!(folder_changes_text(Some(37), true, true), "37 changed");
        assert_eq!(folder_changes_text(None, false, true), "not a repo");
        assert_eq!(folder_changes_text(None, true, false), "missing");
    }

    #[test]
    fn spec_parses_a_spaced_name() {
        let (name, folders) = parse_spec("Resona RIF web=/tmp/web api=/tmp/api").unwrap();
        assert_eq!(name, "Resona RIF");
        assert_eq!(
            folders,
            vec![
                ("web".into(), "/tmp/web".into()),
                ("api".into(), "/tmp/api".into())
            ]
        );
    }

    #[test]
    fn paths_map_onto_aliases() {
        let project = Project {
            id: "p".into(),
            name: "P".into(),
            folders: vec![
                ProjectFolder {
                    path: "/r/web".into(),
                    alias: "web".into(),
                    ..Default::default()
                },
                ProjectFolder {
                    path: "/r/api".into(),
                    alias: "api".into(),
                    ..Default::default()
                },
            ],
            created_at: 0,
        };
        assert_eq!(
            map_alias_path(Some(&project), "/r/api/src/x.ts").as_deref(),
            Some("@api/src/x.ts")
        );
        assert_eq!(
            map_alias_path(Some(&project), "/r/web").as_deref(),
            Some("@web")
        );
        assert_eq!(map_alias_path(Some(&project), "/other/x"), None);
    }

    #[test]
    fn project_collapsible_chevron_turn() {
        assert_eq!(chevron_turn_radians(true), -std::f32::consts::FRAC_PI_2);
        assert_eq!(chevron_turn_radians(false), 0.0);

        // When open is true (unfolding), the animation starts at folded (-FRAC_PI_2) and lands at open (0.0)
        let open = true;
        let (from, to) = (chevron_turn_radians(open), chevron_turn_radians(!open));
        assert_eq!(from, -std::f32::consts::FRAC_PI_2);
        assert_eq!(to, 0.0);

        // When open is false (folding), the animation starts at open (0.0) and lands at folded (-FRAC_PI_2)
        let open = false;
        let (from, to) = (chevron_turn_radians(open), chevron_turn_radians(!open));
        assert_eq!(from, 0.0);
        assert_eq!(to, -std::f32::consts::FRAC_PI_2);
    }

    #[test]
    fn project_folder_card_hover_out_cancels_before_delay_and_click_suppresses() {
        let temp_dir =
            std::env::temp_dir().join(format!("keel-test-projects-{}", std::process::id()));
        let mut projects = Projects::load(&temp_dir);
        let t0 = std::time::Instant::now();

        // 1. Pointer hovers on project header
        projects.set_folder_card("resona", 120.0, Some(true), None, t0);
        assert!(projects.folder_card.is_some());
        assert_eq!(projects.folder_card.as_ref().unwrap().id, "resona");
        assert!(projects.folder_card.as_ref().unwrap().over_header);
        assert_eq!(projects.folder_card.as_ref().unwrap().left, None);

        // 2. Pointer hovers out after only 100ms (< SUMMARY_HOVER_DELAY = 350ms)
        let t_leave = t0 + std::time::Duration::from_millis(100);
        projects.set_folder_card("resona", 120.0, Some(false), None, t_leave);

        // The card is cancelled immediately so it never pops up later!
        assert!(projects.folder_card.is_none());

        // 3. Pointer hovers and stays past SUMMARY_HOVER_DELAY (e.g. 400ms)
        projects.set_folder_card("resona", 120.0, Some(true), None, t0);
        let t_leave_late = t0 + std::time::Duration::from_millis(400);
        projects.set_folder_card("resona", 120.0, Some(false), None, t_leave_late);

        // Card was already ripe, so leaving gives grace period to cross into card
        assert!(projects.folder_card.is_some());
        assert_eq!(
            projects.folder_card.as_ref().unwrap().left,
            Some(t_leave_late)
        );

        // 4. Moving pointer over card clears left
        let t_on_card = t_leave_late + std::time::Duration::from_millis(50);
        projects.set_folder_card("resona", 120.0, None, Some(true), t_on_card);
        assert_eq!(projects.folder_card.as_ref().unwrap().left, None);
        assert!(projects.folder_card.as_ref().unwrap().over_card);

        projects.set_folder_card("other", 150.0, Some(true), None, t_on_card);
        let card = projects.folder_card.as_ref().unwrap();
        assert_eq!(card.id, "other");
        assert_eq!(card.delay(), Duration::ZERO);
        assert!(card.warm);
    }
}
