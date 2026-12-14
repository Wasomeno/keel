//! Slash commands and skills Keel discovers from disk, for the
//! composer's `/` menu. The entry carries the exact text to put in the
//! message, and Keel expands it when the message arrives: `prompts/*.md` as
//! `/name` (a subfolder namespaces the name, `a/b.md` → `/a:b`). Skills
//! come from the same scan as Settings (`skills`): enabled ones only,
//! including manual-only skills, since `/name` is how those run.
//!
//! A project command wins over a user one with the same name.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandEntry {
    /// What the menu shows: `review`, `frontend:component`.
    pub name: String,
    /// The text that invokes it, as typed into the message: `/review`.
    pub insert: String,
    pub description: String,
    /// `"command"` or `"skill"`.
    pub kind: &'static str,
    /// `"project"`, `"user"`, or `"builtin"`.
    pub scope: &'static str,
}

/// Most entries returned; a runaway commands folder can't flood the menu.
const MAX_ENTRIES: usize = 500;
/// Deepest a commands folder is walked for namespaced commands.
const MAX_DEPTH: usize = 4;

/// The commands and skills Keel would pick up in `cwd` with `agent` as its
/// folder. Commands are project then user; skills follow, enabled only.
pub fn list_commands_sync(cwd: Option<&Path>, agent: &Path) -> Vec<CommandEntry> {
    list_commands_at(cwd, agent, &crate::skills::home_dir())
}

pub(crate) fn list_commands_at(cwd: Option<&Path>, agent: &Path, home: &Path) -> Vec<CommandEntry> {
    let mut sources: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(cwd) = cwd {
        sources.push((
            cwd.join(keel_harness::PROJECT_AGENT_DIR).join("prompts"),
            "project",
        ));
    }
    sources.push((agent.join("prompts"), "user"));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (dir, scope) in sources {
        let mut found = commands_in(&dir);
        found.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, description) in found {
            if out.len() >= MAX_ENTRIES {
                return out;
            }
            if seen.insert(name.clone()) {
                out.push(CommandEntry {
                    insert: format!("/{name}"),
                    name,
                    description,
                    kind: "command",
                    scope,
                });
            }
        }
    }
    if let Ok(skills) = crate::skills::list_skills_at(cwd, agent, home) {
        for skill in skills.into_iter().filter(|skill| skill.enabled) {
            if out.len() >= MAX_ENTRIES {
                break;
            }
            let scope: &'static str = match skill.scope.as_str() {
                "project" => "project",
                "builtin" => "builtin",
                _ => "user",
            };
            if seen.insert(skill.name.clone()) {
                out.push(CommandEntry {
                    name: skill.name,
                    insert: skill.insert,
                    description: clip_menu(&skill.description),
                    kind: "skill",
                    scope,
                });
            }
        }
    }
    out
}

/// Translates a leading `/{skill_name}` to the native agent’s `/skill:{skill_name}` invocation.
pub fn translate_skill_for_harness(text: &str, cwd: Option<&Path>, agent: &Path) -> String {
    translate_skill_at(text, cwd, agent, &crate::skills::home_dir())
}

pub(crate) fn translate_skill_at(
    text: &str,
    cwd: Option<&Path>,
    agent: &Path,
    home: &Path,
) -> String {
    let trimmed = text.trim_start();
    if !trimmed.starts_with('/') || trimmed.starts_with("/skill:") {
        return text.to_string();
    }
    let after_slash = &trimmed[1..];
    let end_of_cmd = after_slash
        .find(char::is_whitespace)
        .unwrap_or(after_slash.len());
    let cmd_name = &after_slash[..end_of_cmd];
    if cmd_name.is_empty() {
        return text.to_string();
    }
    let commands = list_commands_at(cwd, agent, home);
    let is_skill = commands
        .iter()
        .any(|c| c.kind == "skill" && c.name == cmd_name);
    if is_skill {
        let prefix_len = text.len() - trimmed.len();
        let leading_ws = &text[..prefix_len];
        let rest = &after_slash[end_of_cmd..];
        format!("{leading_ws}/skill:{cmd_name}{rest}")
    } else {
        text.to_string()
    }
}

fn clip_menu(text: &str) -> String {
    match text.char_indices().nth(140) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}

/// `*.md` under `dir`, a subfolder joining the name with `:`.
fn commands_in(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    walk_md(dir, dir, 0, &mut out);
    out
}

fn walk_md(root: &Path, dir: &Path, depth: usize, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < MAX_DEPTH {
                walk_md(root, &path, depth + 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "md") {
            let Ok(rel) = path
                .with_extension("")
                .strip_prefix(root)
                .map(Path::to_path_buf)
            else {
                continue;
            };
            let name = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join(":");
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            out.push((name, describe(&text).1));
        }
    }
}

/// A markdown file's front matter `name` and `description`; without a
/// description, its first line of text, cut to a menu's length.
fn describe(text: &str) -> (Option<String>, String) {
    let mut lines = text.lines();
    let (mut name, mut description) = (None, None);
    let mut body_start = 0;
    if text.starts_with("---") {
        lines.next();
        for (ix, line) in lines.by_ref().enumerate() {
            if line.trim() == "---" {
                body_start = ix + 2;
                break;
            }
            let unquote = |v: &str| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
            if let Some(v) = line.strip_prefix("name:") {
                name = Some(unquote(v)).filter(|v| !v.is_empty());
            } else if let Some(v) = line.strip_prefix("description:") {
                description = Some(unquote(v)).filter(|v| !v.is_empty());
            }
        }
    }
    let description = description.unwrap_or_else(|| {
        text.lines()
            .skip(body_start)
            .map(|l| l.trim().trim_start_matches('#').trim())
            .find(|l| !l.is_empty())
            .unwrap_or_default()
            .to_string()
    });
    let description = match description.char_indices().nth(140) {
        Some((cut, _)) => format!("{}…", &description[..cut]),
        None => description,
    };
    (name, description)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn finds_native_commands_and_skills_project_first() {
        let tmp = std::env::temp_dir().join(format!("keel-commands-{}", uuid::Uuid::new_v4()));
        let (agent, project) = (tmp.join("agent"), tmp.join("project"));
        write(
            &agent.join("prompts/review.md"),
            "---\ndescription: Review the diff\n---\nBody",
        );
        write(
            &agent.join("prompts/deploy.md"),
            "# Deploy to staging\nsteps",
        );
        write(&project.join(".keel/prompts/review.md"), "Project review");
        write(
            &project.join(".keel/prompts/frontend/component.md"),
            "Make a component",
        );
        write(&project.join(".git"), "");
        write(
            &agent.join("skills/pdf/SKILL.md"),
            "---\nname: pdf-tools\ndescription: \"Work with PDFs\"\n---\n",
        );
        write(&agent.join("skills/bare/SKILL.md"), "Just text");

        let got = list_commands_at(Some(&project), &agent, &tmp.join("home"));
        let names: Vec<(&str, &str, &str)> = got
            .iter()
            .map(|c| (c.insert.as_str(), c.scope, c.description.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("/frontend:component", "project", "Make a component"),
                ("/review", "project", "Project review"),
                ("/deploy", "user", "Deploy to staging"),
                ("/pdf-tools", "user", "Work with PDFs"),
            ]
        );
        assert_eq!(
            got.iter().map(|c| c.kind).collect::<Vec<_>>(),
            ["command", "command", "command", "skill"]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn indonesian_natural_is_not_listed_as_a_command_or_skill() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let agent = repo_root.join("target/nonexistent-agent");
        let got = list_commands_at(
            Some(repo_root),
            &agent,
            &repo_root.join("target/nonexistent-home"),
        );
        assert!(
            !got.iter().any(|c| c.name.contains("indonesian-natural")
                || c.insert.contains("indonesian-natural"))
        );
    }

    #[test]
    fn visible_builtin_skills_appear_as_slash_skills() {
        let tmp = std::env::temp_dir().join(format!("keel-commands-{}", uuid::Uuid::new_v4()));
        let data = tmp.join("data");
        let agent = data.join("harnesses").join("keel").join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        keel_harness::ensure_builtin_skills(&data);
        let home = tmp.join("home");

        let got = list_commands_at(None, &agent, &home);
        let row = got
            .iter()
            .find(|c| c.name == "keel-docx")
            .expect("keel-docx is a slash command");
        assert_eq!(
            (row.insert.as_str(), row.kind, row.scope),
            ("/keel-docx", "skill", "builtin")
        );
        assert!(!row.description.is_empty());
        assert_eq!(
            translate_skill_at("/keel-docx draft a memo", None, &agent, &home),
            "/skill:keel-docx draft a memo"
        );
        let design = got.iter().find(|c| c.name == "keel-design-frames").unwrap();
        assert_eq!((design.kind, design.scope), ("skill", "builtin"));
        assert_eq!(
            translate_skill_at(
                "/keel-design-frames design an onboarding screen",
                None,
                &agent,
                &home
            ),
            "/skill:keel-design-frames design an onboarding screen"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn translates_skill_to_native_command() {
        let tmp = std::env::temp_dir().join(format!("keel-commands-{}", uuid::Uuid::new_v4()));
        let (agent, project) = (tmp.join("agent"), tmp.join("project"));
        write(
            &agent.join("prompts/review.md"),
            "---\ndescription: Review\n---\nBody",
        );
        write(
            &agent.join("skills/pdf/SKILL.md"),
            "---\nname: pdf-tools\ndescription: \"Work with PDFs\"\n---\n",
        );

        assert_eq!(
            translate_skill_at(
                "/pdf-tools extract doc.pdf",
                Some(&project),
                &agent,
                &tmp.join("home")
            ),
            "/skill:pdf-tools extract doc.pdf"
        );
        assert_eq!(
            translate_skill_at("/pdf-tools", Some(&project), &agent, &tmp.join("home")),
            "/skill:pdf-tools"
        );
        assert_eq!(
            translate_skill_at(
                "/review the diff",
                Some(&project),
                &agent,
                &tmp.join("home")
            ),
            "/review the diff"
        );
        assert_eq!(
            translate_skill_at("just text", Some(&project), &agent, &tmp.join("home")),
            "just text"
        );
        assert_eq!(
            translate_skill_at(
                "/skill:pdf-tools",
                Some(&project),
                &agent,
                &tmp.join("home")
            ),
            "/skill:pdf-tools"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
