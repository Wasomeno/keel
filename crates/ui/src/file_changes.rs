//! The files a turn changed, as the engine's generative UI chose to show
//! them (a `ui` part with `component: "files"`): each with its git status
//! and line counts against the last commit.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// Relative to the chat folder.
    pub path: String,
    /// `M`, `A`, `D`, `R`, `U` or `?` (untracked).
    pub status: char,
    /// `None` for binary and untracked files.
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChanges {
    /// The chat folder, to open a file.
    pub root: String,
    pub files: Vec<FileChange>,
    /// Changed files not listed.
    pub more: usize,
}

impl FileChanges {
    /// A files spec; `None` for another component or no files.
    pub fn from_spec(spec: &Value) -> Option<Self> {
        if !matches!(spec["component"].as_str(), Some("files" | "documents")) {
            return None;
        }
        let count = |v: &Value| v.as_u64().map(|n| n as u32);
        let files: Vec<FileChange> = spec["files"]
            .as_array()?
            .iter()
            .filter_map(|f| {
                Some(FileChange {
                    path: f["path"].as_str()?.to_string(),
                    status: f["status"]
                        .as_str()
                        .and_then(|s| s.chars().next())
                        .unwrap_or('M'),
                    added: count(&f["added"]),
                    removed: count(&f["removed"]),
                })
            })
            .collect();
        (!files.is_empty()).then(|| Self {
            root: spec["root"].as_str().unwrap_or_default().to_string(),
            files,
            more: spec["more"].as_u64().unwrap_or(0) as usize,
        })
    }

    /// Lines added and removed across the listed files.
    pub fn totals(&self) -> (u32, u32) {
        self.files.iter().fold((0, 0), |(a, r), f| {
            (a + f.added.unwrap_or(0), r + f.removed.unwrap_or(0))
        })
    }

    /// "3 files changed".
    pub fn headline(&self) -> String {
        let n = self.files.len() + self.more;
        format!("{n} {} changed", if n == 1 { "file" } else { "files" })
    }

    /// The absolute path of a listed file.
    pub fn abs(&self, file: &FileChange) -> String {
        std::path::Path::new(&self.root)
            .join(&file.path)
            .to_string_lossy()
            .into_owned()
    }

    /// For the transcript's height memo.
    pub fn content_len(&self) -> usize {
        self.files.iter().map(|f| f.path.len() + 4).sum::<usize>() + self.more
    }
}

/// Documents are independent deliverables even when an older files card
/// groups them with source changes. Deleted files stay in the diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub path: String,
    pub kind: &'static str,
    pub bytes: u64,
}

impl FileChanges {
    pub fn take_documents(&mut self) -> Vec<Document> {
        // Only a standalone page is a preview. Keep multi-file edits together.
        let single = self.files.len() == 1 && self.more == 0;
        let mut documents = Vec::new();
        self.files.retain(|file| {
            let path = std::path::Path::new(&file.path);
            let html = single
                && matches!(
                    crate::files::FileKind::of(path),
                    crate::files::FileKind::Html
                );
            let kind = if html {
                "HTML"
            } else if let Some(kind) = keel_proto::document_type(path) {
                kind
            } else {
                return true;
            };
            if file.status == 'D' {
                return true;
            }
            let path = std::path::Path::new(&self.root).join(path);
            // Untracked deletions have no Git status. Saved cards can also
            // carry a size from before the document was removed.
            let Ok(meta) = path.metadata() else {
                return html;
            };
            if !meta.is_file() || (html && meta.len() > crate::files::TEXT_LIMIT) {
                return html;
            }
            documents.push(Document {
                path: path.to_string_lossy().into_owned(),
                kind,
                bytes: meta.len(),
            });
            false
        });
        documents
    }
}

/// Five diffstat blocks, as GitHub draws them: how many are green and red.
pub fn blocks(added: u32, removed: u32) -> (usize, usize) {
    let total = added + removed;
    if total == 0 {
        return (0, 0);
    }
    let filled = (total as usize).min(5);
    let green = ((added as f32 / total as f32) * filled as f32).round() as usize;
    (green, filled - green)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_single_live_html_becomes_a_preview() {
        let root = std::env::temp_dir().join(format!("keel-html-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for name in ["index.html", "Page.HTM"] {
            std::fs::write(root.join(name), "<h1>Hello</h1>").unwrap();
            let card = FileChanges::from_spec(&json!({
                "component": "files", "root": root, "files": [{"path": name}]
            }))
            .unwrap();
            let mut single = card.clone();
            let docs = single.take_documents();
            assert!(single.files.is_empty());
            assert_eq!(docs.len(), 1);
            assert_eq!(docs[0].kind, "HTML");
            assert_eq!(docs[0].path, root.join(name).to_string_lossy());
            let mut mixed = card.clone();
            mixed.files.push(card.files[0].clone());
            let mut partial = card.clone();
            partial.more = 1;
            let mut deleted = card.clone();
            deleted.files[0].status = 'D';
            for mut diff in [mixed, partial, deleted] {
                let original = diff.clone();
                assert!(diff.take_documents().is_empty());
                assert_eq!(diff, original);
            }
            std::fs::remove_file(root.join(name)).unwrap();
            assert!(card.clone().take_documents().is_empty());
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn document_cards_require_live_files_and_leave_diffs_alone() {
        let root = std::env::temp_dir().join(format!("keel-docs-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let deck = root.join("deck.PPTX");
        std::fs::write(&deck, b"deck").unwrap();
        let mut mixed = FileChanges::from_spec(&json!({
            "component": "files", "root": root, "files": [
                {"path": "deck.PPTX", "status": "?"},
                {"path": "gone.pdf", "status": "M"},
                {"path": "gone.docx"},
                {"path": "deleted.pdf", "status": "D"},
                {"path": "main.rs", "added": 3}
            ]
        }))
        .unwrap();
        let docs = mixed.take_documents();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].path, deck.to_string_lossy());
        assert_eq!(docs[0].bytes, 4);
        assert_eq!(mixed.files[0].path, "deleted.pdf");
        assert_eq!(mixed.headline(), "2 files changed");
        assert_eq!(mixed.totals(), (3, 0));

        let mut saved = FileChanges::from_spec(&json!({
            "component": "documents", "root": root, "files": [
                {"path": deck, "bytes": 4}
            ]
        }))
        .unwrap();
        std::fs::remove_file(deck).unwrap();
        assert!(saved.take_documents().is_empty());
        assert!(saved.files.is_empty());
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn totals_headline_and_blocks() {
        let card = FileChanges::from_spec(
            &json!({ "component": "files", "root": "/w", "more": 1, "files": [
            { "path": "src/a.rs", "status": "M", "added": 12, "removed": 3 },
            { "path": "img.png", "status": "?", "added": null, "removed": null },
        ] }),
        )
        .unwrap();
        assert_eq!(card.totals(), (12, 3));
        assert_eq!(card.headline(), "3 files changed");
        assert_eq!(card.abs(&card.files[0]), "/w/src/a.rs");
        assert_eq!(blocks(12, 3), (4, 1));
        assert_eq!(blocks(1, 1), (1, 1));
        assert_eq!(blocks(0, 0), (0, 0));
    }
}
