//! Skills Keel owns and ships with the app.
//!
//! Each skill's `SKILL.md` is compiled into the binary and written to the
//! profile's built-in skills folder at startup. The folder is managed by Keel:
//! files are rewritten when their embedded text changes, and nothing here
//! reads or removes a project skill. The document and design skills live in
//! separate subfolders so the engine can list them without exposing the Indonesian
//! writing skill, which stays available only through the agent's own
//! discovery and slash surfaces that already knew about it.

use std::fs;
use std::path::{Path, PathBuf};

use crate::keel::KeelProfile;

/// Bundled skill for natural Bahasa Indonesia prose, loaded on demand via `skill`.
pub const INDONESIAN_SKILL: &str = include_str!("../../../prompts/skills/indonesian-natural/SKILL.md");

pub const DESIGN_SKILLS_DIR: &str = "design";
pub const DESIGN_FRAMES_SKILL_NAME: &str = "keel-design-frames";
const DESIGN_FRAMES_SKILL: &str = include_str!("../../../prompts/skills/keel-design-frames/SKILL.md");
pub const MODELING_SKILL_NAME: &str = "keel-modeling";
const MODELING_SKILL: &str = include_str!("../../../prompts/skills/keel-modeling/SKILL.md");

const KEEL_DOCX_SKILL: &str = include_str!("../../../prompts/skills/keel-docx/SKILL.md");
const KEEL_DOCX_INSPECTOR: &str = include_str!("../../../prompts/skills/keel-docx/scripts/inspect.py");
const KEEL_PDF_CREATE_SKILL: &str = include_str!("../../../prompts/skills/keel-pdf-create/SKILL.md");
const KEEL_PDF_EDIT_SKILL: &str = include_str!("../../../prompts/skills/keel-pdf-edit/SKILL.md");
const KEEL_PDF_EXTRACT_SKILL: &str = include_str!("../../../prompts/skills/keel-pdf-extract/SKILL.md");
const KEEL_PPTX_CREATE_SKILL: &str = include_str!("../../../prompts/skills/keel-pptx-create/SKILL.md");
const KEEL_PPTX_EDIT_SKILL: &str = include_str!("../../../prompts/skills/keel-pptx-edit/SKILL.md");
const KEEL_PPTX_EXTRACT_SKILL: &str = include_str!("../../../prompts/skills/keel-pptx-extract/SKILL.md");

// Only SKILL.md is listed in the catalog. These guides are read on demand.
const MODELING_REFERENCES: &[(&str, &str)] = &[
    (
        "animation.md",
        include_str!("../../../prompts/skills/keel-modeling/references/animation.md"),
    ),
    (
        "architecture.md",
        include_str!("../../../prompts/skills/keel-modeling/references/architecture.md"),
    ),
    (
        "environment.md",
        include_str!("../../../prompts/skills/keel-modeling/references/environment.md"),
    ),
    (
        "export.md",
        include_str!("../../../prompts/skills/keel-modeling/references/export.md"),
    ),
    (
        "geometry-quality.md",
        include_str!("../../../prompts/skills/keel-modeling/references/geometry-quality.md"),
    ),
    (
        "hard-surface.md",
        include_str!("../../../prompts/skills/keel-modeling/references/hard-surface.md"),
    ),
    (
        "materials-and-color.md",
        include_str!("../../../prompts/skills/keel-modeling/references/materials-and-color.md"),
    ),
    (
        "modeling-fundamentals.md",
        include_str!("../../../prompts/skills/keel-modeling/references/modeling-fundamentals.md"),
    ),
    (
        "props-and-vehicles.md",
        include_str!("../../../prompts/skills/keel-modeling/references/props-and-vehicles.md"),
    ),
    (
        "stylized-modeling.md",
        include_str!("../../../prompts/skills/keel-modeling/references/stylized-modeling.md"),
    ),
];

const DESIGN_FILES: &[(&str, &str)] = &[
    (
        "gallery.html",
        include_str!("../../../prompts/skills/keel-document-design/gallery.html"),
    ),
    (
        "styles.md",
        include_str!("../../../prompts/skills/keel-document-design/styles.md"),
    ),
];

/// One compiled-in skill and the folder name it is written under.
pub struct BuiltinSkill {
    pub name: &'static str,
    pub source: &'static str,
}

/// Word, PDF, and PowerPoint workflows available in every chat.
pub const DOCUMENT_SKILLS: &[BuiltinSkill] = &[
    BuiltinSkill {
        name: "keel-docx",
        source: KEEL_DOCX_SKILL,
    },
    BuiltinSkill {
        name: "keel-pdf-create",
        source: KEEL_PDF_CREATE_SKILL,
    },
    BuiltinSkill {
        name: "keel-pdf-edit",
        source: KEEL_PDF_EDIT_SKILL,
    },
    BuiltinSkill {
        name: "keel-pdf-extract",
        source: KEEL_PDF_EXTRACT_SKILL,
    },
    BuiltinSkill {
        name: "keel-pptx-create",
        source: KEEL_PPTX_CREATE_SKILL,
    },
    BuiltinSkill {
        name: "keel-pptx-edit",
        source: KEEL_PPTX_EDIT_SKILL,
    },
    BuiltinSkill {
        name: "keel-pptx-extract",
        source: KEEL_PPTX_EXTRACT_SKILL,
    },
    BuiltinSkill {
        name: "keel-document-design",
        source: include_str!("../../../prompts/skills/keel-document-design/SKILL.md"),
    },
];

/// One registered discovery group. Keep its managed path stable across upgrades.
struct BuiltinGroup {
    directory: Option<&'static str>,
    visible: bool,
    skills: &'static [BuiltinSkill],
}

const BUILTIN_GROUPS: &[BuiltinGroup] = &[
    BuiltinGroup {
        directory: None,
        visible: false,
        skills: &[BuiltinSkill {
            name: "indonesian-natural",
            source: INDONESIAN_SKILL,
        }],
    },
    BuiltinGroup {
        directory: Some("documents"),
        visible: true,
        skills: DOCUMENT_SKILLS,
    },
    BuiltinGroup {
        directory: Some(DESIGN_SKILLS_DIR),
        visible: true,
        skills: &[
            BuiltinSkill { name: DESIGN_FRAMES_SKILL_NAME, source: DESIGN_FRAMES_SKILL },
            BuiltinSkill { name: MODELING_SKILL_NAME, source: MODELING_SKILL },
        ],
    },
];

/// Directory names the Settings and composer catalogs can expose as built-ins.
pub fn visible_skill_directories() -> impl Iterator<Item = &'static str> {
    BUILTIN_GROUPS
        .iter()
        .filter(|group| group.visible)
        .filter_map(|group| group.directory)
}

/// `{data_dir}/harnesses/keel/builtin-skills`.
pub fn builtin_skills_root(data_dir: &Path) -> PathBuf {
    KeelProfile::home(data_dir).join("builtin-skills")
}

/// `{data_dir}/harnesses/keel/builtin-skills/documents`, the root the engine
/// lists and the native harness scans for the Word, PDF, and PowerPoint skills.
pub fn document_skills_root(data_dir: &Path) -> PathBuf {
    builtin_skills_root(data_dir).join("documents")
}

/// {data_dir}/harnesses/keel/builtin-skills/design, for native interface design.
pub fn design_skills_root(data_dir: &Path) -> PathBuf {
    builtin_skills_root(data_dir).join(DESIGN_SKILLS_DIR)
}

/// Write every managed skill, replacing a copy only when its text differs.
/// Runs at engine start and again before a native session, so the files exist
/// before the first chat and after a data folder is moved or restored.
pub fn ensure_builtin_skills(data_dir: &Path) {
    let root = builtin_skills_root(data_dir);
    for group in BUILTIN_GROUPS {
        let directory = group
            .directory
            .map_or_else(|| root.clone(), |name| root.join(name));
        for skill in group.skills {
            write_skill(&directory, skill.name, skill.source);
        }
    }
    let references = design_skills_root(data_dir)
        .join(MODELING_SKILL_NAME)
        .join("references");
    for &(name, source) in MODELING_REFERENCES {
        write_skill_file(&references.join(name), source);
    }
    let document_root = document_skills_root(data_dir);
    let design = document_root.join("keel-document-design");
    for &(name, source) in DESIGN_FILES {
        write_skill_file(&design.join(name), source);
    }
    write_skill_file(
        &document_root.join("keel-docx/scripts/inspect.py"),
        KEEL_DOCX_INSPECTOR,
    );
}

fn write_skill(root: &Path, name: &str, source: &str) {
    write_skill_file(&root.join(name).join("SKILL.md"), source);
}

fn write_skill_file(path: &Path, source: &str) {
    if fs::read_to_string(path).ok().as_deref() == Some(source) {
        return;
    }
    if let Err(err) = crate::write_private(path, source) {
        tracing::warn!(
            target: "keel_harness::builtin_skills",
            error = %err,
            path = %path.display(),
            "builtin skill write failed"
        );
    }
}

/// Only compiled-in resources are addressable by external sessions. No file lookups.
pub(crate) fn shared_skills(modeling: bool, frames: bool) -> std::collections::BTreeMap<String, &'static str> {
    let mut entries = std::collections::BTreeMap::new();
    for skill in BUILTIN_GROUPS.iter().filter(|group| group.visible).flat_map(|group| group.skills) {
        if (skill.name == MODELING_SKILL_NAME && !modeling)
            || (skill.name == DESIGN_FRAMES_SKILL_NAME && !frames) {
            continue;
        }
        entries.insert(skill.name.to_owned(), skill.source);
    }
    if modeling {
        for (name, text) in MODELING_REFERENCES {
            entries.insert(format!("keel-modeling/references/{name}"), *text);
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frontmatter(source: &str) -> (String, String) {
        let mut name = String::new();
        let mut description = String::new();
        for line in source.lines().skip(1).take_while(|line| *line != "---") {
            if let Some(value) = line.strip_prefix("name:") {
                name = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("description:") {
                description = value.trim().to_string();
            }
        }
        (name, description)
    }

    #[test]
    fn document_skills_carry_their_names_and_descriptions() {
        assert_eq!(DOCUMENT_SKILLS.len(), 8);
        let names: Vec<&str> = DOCUMENT_SKILLS.iter().map(|skill| skill.name).collect();
        assert_eq!(
            names,
            [
                "keel-docx",
                "keel-pdf-create",
                "keel-pdf-edit",
                "keel-pdf-extract",
                "keel-pptx-create",
                "keel-pptx-edit",
                "keel-pptx-extract",
                "keel-document-design",
            ]
        );
        for skill in DOCUMENT_SKILLS {
            assert!(skill.source.starts_with("---\nname: "), "{}", skill.name);
            let (name, description) = frontmatter(skill.source);
            assert_eq!(name, skill.name);
            assert!(
                !description.is_empty() && description.len() < 1024,
                "{}",
                skill.name
            );
        }
    }

    #[test]
    fn document_skills_keep_documents_local_and_report_gaps() {
        for skill in DOCUMENT_SKILLS {
            let text = skill.source;
            assert!(text.contains("Do not upload"), "{}", skill.name);
            assert!(
                text.contains("without the user's permission"),
                "{}",
                skill.name
            );
            assert!(
                text.contains("could not verify") || text.contains("could not perform"),
                "{}",
                skill.name
            );
        }
    }

    #[test]
    fn each_document_skill_covers_its_own_format() {
        let docx = DOCUMENT_SKILLS[0].source;
        for needle in ["DOCX", "DOC", "ODT", "RTF", "python-docx", "soffice"] {
            assert!(docx.contains(needle), "keel-docx is missing {needle}");
        }
        let pdf = DOCUMENT_SKILLS[1].source;
        assert!(
            pdf.contains("pdftoppm"),
            "keel-pdf-create is missing a render check"
        );
        let pptx = DOCUMENT_SKILLS[4].source;
        for needle in ["PPTX", "python-pptx", "speaker notes", "soffice"] {
            assert!(
                pptx.contains(needle),
                "keel-pptx-create is missing {needle}"
            );
        }
        assert!(DOCUMENT_SKILLS[6].source.contains("slide number"));
    }

    #[test]
    fn ensure_writes_every_skill_on_first_start_and_repairs_drift() {
        let root =
            std::env::temp_dir().join(format!("keel-builtin-skills-{}", uuid::Uuid::new_v4()));
        let data = root.join("data");
        ensure_builtin_skills(&data);

        let documents = document_skills_root(&data);
        for skill in DOCUMENT_SKILLS {
            let file = documents.join(skill.name).join("SKILL.md");
            assert_eq!(fs::read_to_string(&file).unwrap(), skill.source);
        }
        let indonesian = builtin_skills_root(&data)
            .join("indonesian-natural")
            .join("SKILL.md");
        assert_eq!(fs::read_to_string(&indonesian).unwrap(), INDONESIAN_SKILL);

        let design = documents.join("keel-document-design");
        for &(name, source) in DESIGN_FILES {
            assert_eq!(fs::read_to_string(design.join(name)).unwrap(), source);
            fs::write(design.join(name), "stale").unwrap();
        }
        let drifted = documents.join("keel-docx").join("SKILL.md");
        fs::write(&drifted, "stale").unwrap();
        ensure_builtin_skills(&data);
        for &(name, source) in DESIGN_FILES {
            assert_eq!(fs::read_to_string(design.join(name)).unwrap(), source);
        }
        assert_eq!(
            fs::read_to_string(&drifted).unwrap(),
            DOCUMENT_SKILLS[0].source
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn modeling_skill_installs_and_repairs_on_demand_references() {
        let data = std::env::temp_dir().join(format!("keel-modeling-{}", uuid::Uuid::new_v4()));
        ensure_builtin_skills(&data);
        let root = design_skills_root(&data);
        let catalog = keel_core::SkillCatalog::discover_roots([root.as_path()]);
        let listing = catalog.listing().unwrap();
        assert!(listing.contains(MODELING_SKILL_NAME));
        let instructions = catalog.load(MODELING_SKILL_NAME).unwrap().instructions();
        for term in ["model_preview", "quad", "iso", "model_inspect", "visual review was unavailable"] {
            assert!(instructions.contains(term), "{term}");
        }

        let references = root.join(MODELING_SKILL_NAME).join("references");
        assert_eq!(MODELING_REFERENCES.len(), 10);
        assert_eq!(instructions.matches("](references/").count(), MODELING_REFERENCES.len());
        for &(name, source) in MODELING_REFERENCES {
            assert!(instructions.contains(&format!("](references/{name})")));
            assert!(!listing.contains(name));
            assert_eq!(fs::read_to_string(references.join(name)).unwrap(), source);
        }
        let (name, source) = MODELING_REFERENCES[0];
        fs::write(references.join(name), "stale").unwrap();
        ensure_builtin_skills(&data);
        assert_eq!(fs::read_to_string(references.join(name)).unwrap(), source);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn design_frames_skill_is_materialized_discoverable_and_loaded_on_demand() {
        let data = std::env::temp_dir().join(format!("keel-design-skill-{}", uuid::Uuid::new_v4()));
        ensure_builtin_skills(&data);
        let name = DESIGN_FRAMES_SKILL_NAME;
        let root = design_skills_root(&data);
        let path = root.join(name).join("SKILL.md");
        assert_eq!(frontmatter(DESIGN_FRAMES_SKILL).0, name);
        assert_eq!(fs::read_to_string(&path).unwrap(), DESIGN_FRAMES_SKILL);

        let catalog = keel_core::SkillCatalog::discover_roots([root.as_path()]);
        let listing = catalog.listing().unwrap();
        assert!(listing.contains(name));
        let directions = "Compare two genuinely different compositions";
        let rejection = "Reject and rethink a templated result";
        assert!(!listing.contains(directions));
        assert!(!listing.contains(rejection));
        let instructions = catalog.load(name).unwrap().instructions();
        let phases = [
            "## Choose a composition before building",
            "## Build the chosen native layer tree",
            "## Look, critique, and revise",
        ];
        assert!(
            phases
                .map(|phase| instructions.find(phase).unwrap())
                .windows(2)
                .all(|pair| pair[0] < pair[1])
        );
        for required in [
            directions,
            rejection,
            "design_view",
            "frame_preview",
            "frame_reference",
        ] {
            assert!(instructions.contains(required), "{required}");
        }

        fs::write(&path, "stale").unwrap();
        ensure_builtin_skills(&data);
        assert_eq!(fs::read_to_string(&path).unwrap(), DESIGN_FRAMES_SKILL);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn document_skills_materialize_and_repair_the_docx_inspector() {
        let root =
            std::env::temp_dir().join(format!("keel-docx-inspector-{}", uuid::Uuid::new_v4()));
        ensure_builtin_skills(&root);

        let inspector = document_skills_root(&root).join("keel-docx/scripts/inspect.py");
        assert_eq!(fs::read_to_string(&inspector).unwrap(), KEEL_DOCX_INSPECTOR);
        fs::write(&inspector, "stale").unwrap();
        ensure_builtin_skills(&root);
        assert_eq!(fs::read_to_string(&inspector).unwrap(), KEEL_DOCX_INSPECTOR);

        let _ = fs::remove_dir_all(&root);
    }
}
